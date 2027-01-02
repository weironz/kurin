//! High-throughput log row model with collapsible task groups, multi-dimensional
//! filtering, case-insensitive search across collapsed groups, error jump, and
//! `.log` / `.jsonl` export serialization.
//!
//! Flattening returns lightweight [`RowRef`] indices with zero string cloning so
//! 100,000+ event logs stay responsive even in debug builds.

use std::collections::HashMap;
use std::fmt::Write as _;

use kurin_api::events::{Body, Envelope, Level, OpResult, Stream, Timestamp};

use crate::operation::grid::{parse_task_key, TaskCellState, CLUSTER_COLUMN};
use crate::utils::format::format_precise_ms;

/// Visual row kind rendered in the log console.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LogRowKind {
    Task,
    Line,
    Terminal,
    Note,
    Resource,
    Stage,
    OpState,
}

/// Terminal/lifecycle state carried by task header, terminal, and op-finished rows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RowState {
    Task(TaskCellState),
    Op(OpResult),
}

impl RowState {
    pub fn as_str(self) -> &'static str {
        match self {
            RowState::Task(s) => s.as_str(),
            RowState::Op(OpResult::Succeeded) => "succeeded",
            RowState::Op(OpResult::Failed) => "failed",
            RowState::Op(OpResult::Cancelled) => "cancelled",
        }
    }

    pub fn is_failed(self) -> bool {
        matches!(
            self,
            RowState::Task(TaskCellState::Failed) | RowState::Op(OpResult::Failed)
        )
    }
}

/// Optional metadata stored only for `Body::Resource` rows to keep `LogRow` compact.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResourceMeta {
    pub kind: String,
    pub namespace: Option<String>,
    pub name: String,
    pub ready: bool,
}

/// One stored log row (either top-level or nested inside a [`TaskGroup`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LogRow {
    pub seq: u64,
    pub ts: Timestamp,
    pub row_kind: LogRowKind,
    pub event_type: &'static str,
    pub node: Option<String>,
    pub stage: Option<String>,
    pub task_id: Option<String>,
    pub text: String,
    pub level: Level,
    pub stream: Option<Stream>,
    pub state: Option<RowState>,
    pub ms: Option<u64>,
    pub reason: Option<String>,
    pub resource: Option<Box<ResourceMeta>>,
    pub group_idx: Option<usize>,
    pub grouped: bool,
}

impl LogRow {
    pub fn is_error(&self) -> bool {
        self.level == Level::Error || self.state.is_some_and(RowState::is_failed)
    }
}

/// Collapsible task group collecting `Body::Log { task: Some(..), .. }` and `Body::TaskWarn`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TaskGroup {
    pub task_id: String,
    pub node: Option<String>,
    pub stage: Option<String>,
    pub state: TaskCellState,
    pub start_seq: u64,
    pub start_ts: Timestamp,
    pub ms: Option<u64>,
    pub reason: Option<String>,
    pub children: Vec<LogRow>,
}

impl TaskGroup {
    pub fn header_level(&self) -> Level {
        match self.state {
            TaskCellState::Failed => Level::Error,
            TaskCellState::Warn => Level::Warn,
            _ => Level::Info,
        }
    }
}

/// Top-level timeline entry inside [`LogModel`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LogEntry {
    Group(usize),
    Row(LogRow),
}

/// Zero-copy pointer into a [`LogModel`] returned by [`LogModel::flatten_log`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RowRef {
    Entry(usize),
    GroupHeader(usize),
    GroupChild(usize, usize),
}

/// Borrowed view over a row referenced by [`RowRef`].
#[derive(Clone, Copy, Debug)]
pub enum RowView<'a> {
    Header(&'a TaskGroup),
    Row(&'a LogRow),
}

impl<'a> RowView<'a> {
    pub fn seq(self) -> u64 {
        match self {
            RowView::Header(g) => g.start_seq,
            RowView::Row(r) => r.seq,
        }
    }

    pub fn ts(self) -> Timestamp {
        match self {
            RowView::Header(g) => g.start_ts,
            RowView::Row(r) => r.ts,
        }
    }

    pub fn row_kind(self) -> LogRowKind {
        match self {
            RowView::Header(_) => LogRowKind::Task,
            RowView::Row(r) => r.row_kind,
        }
    }

    pub fn level(self) -> Level {
        match self {
            RowView::Header(g) => g.header_level(),
            RowView::Row(r) => r.level,
        }
    }

    pub fn is_error(self) -> bool {
        match self {
            RowView::Header(g) => g.state == TaskCellState::Failed,
            RowView::Row(r) => r.is_error(),
        }
    }

    pub fn node(self) -> Option<&'a str> {
        match self {
            RowView::Header(g) => g.node.as_deref(),
            RowView::Row(r) => r.node.as_deref(),
        }
    }

    pub fn stage(self) -> Option<&'a str> {
        match self {
            RowView::Header(g) => g.stage.as_deref(),
            RowView::Row(r) => r.stage.as_deref(),
        }
    }

    pub fn task_id(self) -> Option<&'a str> {
        match self {
            RowView::Header(g) => Some(g.task_id.as_str()),
            RowView::Row(r) => r.task_id.as_deref(),
        }
    }

    pub fn stream(self) -> Option<Stream> {
        match self {
            RowView::Header(_) => None,
            RowView::Row(r) => r.stream,
        }
    }

    pub fn grouped(self) -> bool {
        match self {
            RowView::Header(_) => false,
            RowView::Row(r) => r.grouped,
        }
    }
}

/// Multi-dimensional filter applied by [`LogModel::flatten_log`], [`LogModel::search_rows`],
/// and [`LogModel::find_first_error`]. Note: `query` only controls search/highlighting.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LogFilter {
    pub node: Option<String>,
    pub stage: Option<String>,
    pub task: Option<String>,
    pub min_level: Option<Level>,
    pub stream: Option<Stream>,
    pub errors_only: bool,
    pub query: String,
}

/// One search or error-jump match (computed across expanded groups).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LogMatch {
    pub seq: u64,
    pub group_id: Option<String>,
}

/// Mutable log model supporting incremental tail appends and full rebuilds.
#[derive(Debug, Default)]
pub struct LogModel {
    pub entries: Vec<LogEntry>,
    pub groups: Vec<TaskGroup>,
    group_index: HashMap<String, usize>,
    has_error: bool,
}

impl LogModel {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn clear(&mut self) {
        self.entries.clear();
        self.groups.clear();
        self.group_index.clear();
        self.has_error = false;
    }

    pub fn has_error(&self) -> bool {
        self.has_error
    }

    pub fn group(&self, task_id: &str) -> Option<&TaskGroup> {
        let &idx = self.group_index.get(task_id)?;
        self.groups.get(idx)
    }

    pub fn group_by_idx(&self, idx: usize) -> Option<&TaskGroup> {
        self.groups.get(idx)
    }

    pub fn resolve(&self, r: RowRef) -> RowView<'_> {
        match r {
            RowRef::Entry(idx) => match &self.entries[idx] {
                LogEntry::Row(row) => RowView::Row(row),
                LogEntry::Group(g) => RowView::Header(&self.groups[*g]),
            },
            RowRef::GroupHeader(g) => RowView::Header(&self.groups[g]),
            RowRef::GroupChild(g, c) => RowView::Row(&self.groups[g].children[c]),
        }
    }

    pub fn sorted_nodes(&self) -> Vec<String> {
        let mut set = std::collections::BTreeSet::new();
        for g in &self.groups {
            if let Some(n) = g.node.as_deref() {
                if !n.is_empty() {
                    set.insert(n.to_string());
                }
            }
        }
        set.into_iter().collect()
    }

    pub fn sorted_stages(&self) -> Vec<String> {
        let mut set = std::collections::BTreeSet::new();
        for g in &self.groups {
            if let Some(s) = g.stage.as_deref() {
                if !s.is_empty() {
                    set.insert(s.to_string());
                }
            }
        }
        set.into_iter().collect()
    }

    pub fn sorted_tasks(&self) -> Vec<String> {
        let mut tasks: Vec<String> = self.groups.iter().map(|g| g.task_id.clone()).collect();
        tasks.sort();
        tasks
    }

    fn ensure_group(&mut self, task_id: &str, seq: u64, ts: Timestamp) -> usize {
        if let Some(&idx) = self.group_index.get(task_id) {
            return idx;
        }
        let idx = self.groups.len();
        self.groups.push(TaskGroup {
            task_id: task_id.to_string(),
            node: None,
            stage: None,
            state: TaskCellState::Running,
            start_seq: seq,
            start_ts: ts,
            ms: None,
            reason: None,
            children: Vec::new(),
        });
        self.group_index.insert(task_id.to_string(), idx);
        self.entries.push(LogEntry::Group(idx));
        idx
    }

    fn upgrade_group_state(group: &mut TaskGroup, next: TaskCellState) -> bool {
        if next.rank() >= group.state.rank() {
            group.state = next;
            true
        } else {
            false
        }
    }

    /// Incrementally append one event envelope to the log model.
    pub fn append_event(&mut self, ev: &Envelope) {
        match &ev.body {
            Body::OpStarted {
                kind,
                cluster,
                plan_fingerprint,
                kurin,
            } => {
                self.entries.push(LogEntry::Row(LogRow {
                    seq: ev.seq,
                    ts: ev.ts,
                    row_kind: LogRowKind::Note,
                    event_type: ev.body.kind(),
                    node: None,
                    stage: None,
                    task_id: None,
                    text: format!(
                        "op-started {kind} cluster={cluster} kurin={kurin} plan={plan_fingerprint}"
                    ),
                    level: Level::Info,
                    stream: None,
                    state: None,
                    ms: None,
                    reason: None,
                    resource: None,
                    group_idx: None,
                    grouped: false,
                }));
            }
            Body::PhaseStarted { phase } => {
                self.entries.push(LogEntry::Row(LogRow {
                    seq: ev.seq,
                    ts: ev.ts,
                    row_kind: LogRowKind::Stage,
                    event_type: ev.body.kind(),
                    node: None,
                    stage: Some(phase.clone()),
                    task_id: None,
                    text: phase.clone(),
                    level: Level::Info,
                    stream: None,
                    state: None,
                    ms: None,
                    reason: None,
                    resource: None,
                    group_idx: None,
                    grouped: false,
                }));
            }
            Body::PhaseDone { phase, ms } => {
                self.entries.push(LogEntry::Row(LogRow {
                    seq: ev.seq,
                    ts: ev.ts,
                    row_kind: LogRowKind::Stage,
                    event_type: ev.body.kind(),
                    node: None,
                    stage: Some(phase.clone()),
                    task_id: None,
                    text: format!("{phase} ({})", format_precise_ms(*ms as f64)),
                    level: Level::Info,
                    stream: None,
                    state: None,
                    ms: Some(*ms),
                    reason: None,
                    resource: None,
                    group_idx: None,
                    grouped: false,
                }));
            }
            Body::TaskStart { key, node, phase } => {
                let gidx = self.ensure_group(key, ev.seq, ev.ts);
                let g = &mut self.groups[gidx];
                if !node.is_empty() {
                    g.node = Some(node.clone());
                }
                if !phase.is_empty() {
                    g.stage = Some(phase.clone());
                }
                Self::upgrade_group_state(g, TaskCellState::Running);
            }
            Body::TaskSkipped {
                key,
                node,
                phase,
                reason,
            } => {
                let gidx = self.ensure_group(key, ev.seq, ev.ts);
                let g = &mut self.groups[gidx];
                if !node.is_empty() {
                    g.node = Some(node.clone());
                }
                if !phase.is_empty() {
                    g.stage = Some(phase.clone());
                }
                if Self::upgrade_group_state(g, TaskCellState::Skipped) && reason.is_some() {
                    g.reason.clone_from(reason);
                }
                self.entries.push(LogEntry::Row(LogRow {
                    seq: ev.seq,
                    ts: ev.ts,
                    row_kind: LogRowKind::Terminal,
                    event_type: ev.body.kind(),
                    node: non_empty_opt(node),
                    stage: non_empty_opt(phase),
                    task_id: Some(key.clone()),
                    text: String::new(),
                    level: Level::Info,
                    stream: None,
                    state: Some(RowState::Task(TaskCellState::Skipped)),
                    ms: None,
                    reason: reason.clone(),
                    resource: None,
                    group_idx: Some(gidx),
                    grouped: false,
                }));
            }
            Body::TaskDone {
                key,
                node,
                phase,
                ms,
            } => {
                let gidx = self.ensure_group(key, ev.seq, ev.ts);
                let g = &mut self.groups[gidx];
                if !node.is_empty() {
                    g.node = Some(node.clone());
                }
                if !phase.is_empty() {
                    g.stage = Some(phase.clone());
                }
                if Self::upgrade_group_state(g, TaskCellState::Done) {
                    g.ms = Some(*ms);
                }
                self.entries.push(LogEntry::Row(LogRow {
                    seq: ev.seq,
                    ts: ev.ts,
                    row_kind: LogRowKind::Terminal,
                    event_type: ev.body.kind(),
                    node: non_empty_opt(node),
                    stage: non_empty_opt(phase),
                    task_id: Some(key.clone()),
                    text: String::new(),
                    level: Level::Info,
                    stream: None,
                    state: Some(RowState::Task(TaskCellState::Done)),
                    ms: Some(*ms),
                    reason: None,
                    resource: None,
                    group_idx: Some(gidx),
                    grouped: false,
                }));
            }
            Body::TaskReconciled { key, node, phase } => {
                let gidx = self.ensure_group(key, ev.seq, ev.ts);
                let g = &mut self.groups[gidx];
                if !node.is_empty() {
                    g.node = Some(node.clone());
                }
                if !phase.is_empty() {
                    g.stage = Some(phase.clone());
                }
                Self::upgrade_group_state(g, TaskCellState::Reconciled);
                self.entries.push(LogEntry::Row(LogRow {
                    seq: ev.seq,
                    ts: ev.ts,
                    row_kind: LogRowKind::Terminal,
                    event_type: ev.body.kind(),
                    node: non_empty_opt(node),
                    stage: non_empty_opt(phase),
                    task_id: Some(key.clone()),
                    text: String::new(),
                    level: Level::Info,
                    stream: None,
                    state: Some(RowState::Task(TaskCellState::Reconciled)),
                    ms: None,
                    reason: None,
                    resource: None,
                    group_idx: Some(gidx),
                    grouped: false,
                }));
            }
            Body::TaskFailed {
                key,
                node,
                phase,
                reason,
            } => {
                self.has_error = true;
                let gidx = self.ensure_group(key, ev.seq, ev.ts);
                let g = &mut self.groups[gidx];
                if !node.is_empty() {
                    g.node = Some(node.clone());
                }
                if !phase.is_empty() {
                    g.stage = Some(phase.clone());
                }
                if Self::upgrade_group_state(g, TaskCellState::Failed) {
                    g.reason = Some(reason.clone());
                }
                self.entries.push(LogEntry::Row(LogRow {
                    seq: ev.seq,
                    ts: ev.ts,
                    row_kind: LogRowKind::Terminal,
                    event_type: ev.body.kind(),
                    node: non_empty_opt(node),
                    stage: non_empty_opt(phase),
                    task_id: Some(key.clone()),
                    text: String::new(),
                    level: Level::Error,
                    stream: None,
                    state: Some(RowState::Task(TaskCellState::Failed)),
                    ms: None,
                    reason: Some(reason.clone()),
                    resource: None,
                    group_idx: Some(gidx),
                    grouped: false,
                }));
            }
            Body::TaskWarn { key, node, message } => {
                self.has_error = true;
                let gidx = self.ensure_group(key, ev.seq, ev.ts);
                let g = &mut self.groups[gidx];
                if g.node.is_none() && !node.is_empty() {
                    g.node = Some(node.clone());
                }
                if g.stage.is_none() {
                    let parsed = parse_task_key(key);
                    if !parsed.stage.is_empty() {
                        g.stage = Some(parsed.stage);
                    }
                }
                if Self::upgrade_group_state(g, TaskCellState::Warn) {
                    g.reason = Some(message.clone());
                }
                let stage = g.stage.clone();
                g.children.push(LogRow {
                    seq: ev.seq,
                    ts: ev.ts,
                    row_kind: LogRowKind::Line,
                    event_type: ev.body.kind(),
                    node: non_empty_opt(node),
                    stage,
                    task_id: Some(key.clone()),
                    text: message.clone(),
                    level: Level::Warn,
                    stream: Some(Stream::Kurin),
                    state: None,
                    ms: None,
                    reason: None,
                    resource: None,
                    group_idx: Some(gidx),
                    grouped: true,
                });
            }
            Body::Log {
                level,
                node,
                task,
                stream,
                line,
            } => {
                if *level >= Level::Warn {
                    self.has_error = true;
                }
                if let Some(task_id) = task.as_deref().filter(|s| !s.is_empty()) {
                    let gidx = self.ensure_group(task_id, ev.seq, ev.ts);
                    let g = &mut self.groups[gidx];
                    if g.node.is_none() {
                        if let Some(n) = node.as_deref().filter(|s| !s.is_empty()) {
                            g.node = Some(n.to_string());
                        }
                    }
                    if g.stage.is_none() {
                        let parsed = parse_task_key(task_id);
                        if !parsed.stage.is_empty() {
                            g.stage = Some(parsed.stage);
                        }
                    }
                    let stage = g.stage.clone();
                    g.children.push(LogRow {
                        seq: ev.seq,
                        ts: ev.ts,
                        row_kind: LogRowKind::Line,
                        event_type: ev.body.kind(),
                        node: node.clone(),
                        stage,
                        task_id: Some(task_id.to_string()),
                        text: line.clone(),
                        level: *level,
                        stream: Some(*stream),
                        state: None,
                        ms: None,
                        reason: None,
                        resource: None,
                        group_idx: Some(gidx),
                        grouped: true,
                    });
                } else {
                    self.entries.push(LogEntry::Row(LogRow {
                        seq: ev.seq,
                        ts: ev.ts,
                        row_kind: LogRowKind::Line,
                        event_type: ev.body.kind(),
                        node: node.clone(),
                        stage: None,
                        task_id: None,
                        text: line.clone(),
                        level: *level,
                        stream: Some(*stream),
                        state: None,
                        ms: None,
                        reason: None,
                        resource: None,
                        group_idx: None,
                        grouped: false,
                    }));
                }
            }
            Body::Resource {
                kind,
                namespace,
                name,
                ready,
                status,
            } => {
                self.entries.push(LogEntry::Row(LogRow {
                    seq: ev.seq,
                    ts: ev.ts,
                    row_kind: LogRowKind::Resource,
                    event_type: ev.body.kind(),
                    node: None,
                    stage: None,
                    task_id: None,
                    text: status.clone(),
                    level: if *ready { Level::Info } else { Level::Warn },
                    stream: None,
                    state: None,
                    ms: None,
                    reason: None,
                    resource: Some(Box::new(ResourceMeta {
                        kind: kind.clone(),
                        namespace: namespace.clone(),
                        name: name.clone(),
                        ready: *ready,
                    })),
                    group_idx: None,
                    grouped: false,
                }));
            }
            Body::ClusterReady => {
                self.entries.push(LogEntry::Row(LogRow {
                    seq: ev.seq,
                    ts: ev.ts,
                    row_kind: LogRowKind::Note,
                    event_type: ev.body.kind(),
                    node: None,
                    stage: None,
                    task_id: None,
                    text: "cluster ready".to_string(),
                    level: Level::Info,
                    stream: None,
                    state: None,
                    ms: None,
                    reason: None,
                    resource: None,
                    group_idx: None,
                    grouped: false,
                }));
            }
            Body::OpFinished { result, ms, error } => {
                let level = match result {
                    OpResult::Succeeded => Level::Info,
                    OpResult::Cancelled => Level::Warn,
                    OpResult::Failed => {
                        self.has_error = true;
                        Level::Error
                    }
                };
                self.entries.push(LogEntry::Row(LogRow {
                    seq: ev.seq,
                    ts: ev.ts,
                    row_kind: LogRowKind::OpState,
                    event_type: ev.body.kind(),
                    node: None,
                    stage: None,
                    task_id: None,
                    text: String::new(),
                    level,
                    stream: None,
                    state: Some(RowState::Op(*result)),
                    ms: Some(*ms),
                    reason: error.clone(),
                    resource: None,
                    group_idx: None,
                    grouped: false,
                }));
            }
        }
    }

    /// Rebuild the entire model from ordered events.
    pub fn rebuild(&mut self, events: &[Envelope]) {
        self.clear();
        for ev in events {
            self.append_event(ev);
        }
    }

    /// Flatten visible entries and expanded group children into lightweight [`RowRef`]s.
    /// `filter.query` is intentionally ignored here so search highlights without hiding lines.
    pub fn flatten_log(
        &self,
        filter: &LogFilter,
        open_groups: &HashMap<String, bool>,
        all_open: bool,
    ) -> Vec<RowRef> {
        let mut out = Vec::with_capacity(self.entries.len());
        let has_filter = filter.node.is_some()
            || filter.stage.is_some()
            || filter.task.is_some()
            || filter.min_level.is_some()
            || filter.stream.is_some()
            || filter.errors_only;

        for (entry_idx, entry) in self.entries.iter().enumerate() {
            match entry {
                LogEntry::Row(row) => {
                    if !has_filter || row_matches_filter(RowView::Row(row), filter) {
                        out.push(RowRef::Entry(entry_idx));
                    }
                }
                LogEntry::Group(gidx) => {
                    let group = &self.groups[*gidx];
                    let open = is_group_open(group, open_groups, all_open);
                    let header_matches =
                        !has_filter || row_matches_filter(RowView::Header(group), filter);

                    if !open {
                        if header_matches
                            || group
                                .children
                                .iter()
                                .any(|c| row_matches_filter(RowView::Row(c), filter))
                        {
                            out.push(RowRef::GroupHeader(*gidx));
                        }
                        continue;
                    }

                    if !has_filter {
                        out.push(RowRef::GroupHeader(*gidx));
                        for cidx in 0..group.children.len() {
                            out.push(RowRef::GroupChild(*gidx, cidx));
                        }
                    } else if header_matches {
                        out.push(RowRef::GroupHeader(*gidx));
                        for (cidx, child) in group.children.iter().enumerate() {
                            if row_matches_filter(RowView::Row(child), filter) {
                                out.push(RowRef::GroupChild(*gidx, cidx));
                            }
                        }
                    } else {
                        let header_pos = out.len();
                        let mut any_child = false;
                        for (cidx, child) in group.children.iter().enumerate() {
                            if row_matches_filter(RowView::Row(child), filter) {
                                if !any_child {
                                    out.push(RowRef::GroupHeader(*gidx));
                                    any_child = true;
                                }
                                out.push(RowRef::GroupChild(*gidx, cidx));
                            }
                        }
                        debug_assert!(any_child || out.len() == header_pos);
                    }
                }
            }
        }
        out
    }

    /// Case-insensitive search across all groups (including collapsed ones).
    pub fn search_rows(&self, filter: &LogFilter) -> Vec<LogMatch> {
        let trimmed = filter.query.trim();
        if trimmed.is_empty() {
            return Vec::new();
        }
        let needle_lower = trimmed.to_lowercase();
        let rows = self.flatten_log(filter, &HashMap::new(), true);
        let mut matches = Vec::new();
        for rref in rows {
            let view = self.resolve(rref);
            if view_matches_query(view, &needle_lower) {
                let group_id = match rref {
                    RowRef::GroupHeader(g) | RowRef::GroupChild(g, _) => {
                        Some(self.groups[g].task_id.clone())
                    }
                    RowRef::Entry(idx) => match &self.entries[idx] {
                        LogEntry::Row(row) => row.group_idx.map(|g| self.groups[g].task_id.clone()),
                        LogEntry::Group(g) => Some(self.groups[*g].task_id.clone()),
                    },
                };
                matches.push(LogMatch {
                    seq: view.seq(),
                    group_id,
                });
            }
        }
        matches
    }

    /// Locate the first error row across all groups (including collapsed ones).
    pub fn find_first_error(&self, filter: &LogFilter) -> Option<LogMatch> {
        let rows = self.flatten_log(filter, &HashMap::new(), true);
        for rref in rows {
            let view = self.resolve(rref);
            if view.is_error() {
                let group_id = match rref {
                    RowRef::GroupHeader(g) | RowRef::GroupChild(g, _) => {
                        Some(self.groups[g].task_id.clone())
                    }
                    RowRef::Entry(idx) => match &self.entries[idx] {
                        LogEntry::Row(row) => row.group_idx.map(|g| self.groups[g].task_id.clone()),
                        LogEntry::Group(g) => Some(self.groups[*g].task_id.clone()),
                    },
                };
                return Some(LogMatch {
                    seq: view.seq(),
                    group_id,
                });
            }
        }
        None
    }

    /// Searchable / display text for a row reference (borrows when possible).
    pub fn row_search_text(&self, rref: RowRef) -> String {
        match self.resolve(rref) {
            RowView::Header(g) => g.task_id.clone(),
            RowView::Row(row) => row_search_text_owned(row),
        }
    }

    /// Serialize currently flattened rows as human-readable `.log` text.
    pub fn serialize_rows_log_text(&self, rows: &[RowRef]) -> String {
        if rows.is_empty() {
            return String::new();
        }
        let mut out = String::with_capacity(rows.len() * 80);
        for &rref in rows {
            let view = self.resolve(rref);
            let ts = view.ts().format_rfc3339();
            let level = view.level().as_str().to_ascii_uppercase();
            let node = view.node().unwrap_or("-");
            let task = view.task_id().unwrap_or("-");
            let text = self.row_search_text(rref);
            let _ = writeln!(out, "{ts}  {level:<5}  {node:<12}  {task:<34}  {text}");
        }
        out
    }

    /// Serialize currently flattened rows as `.jsonl`.
    pub fn serialize_rows_jsonl(&self, rows: &[RowRef]) -> String {
        if rows.is_empty() {
            return String::new();
        }
        let mut out = String::with_capacity(rows.len() * 120);
        for &rref in rows {
            let view = self.resolve(rref);
            let val = serde_json::json!({
                "seq": view.seq(),
                "ts": view.ts(),
                "level": view.level(),
                "node": view.node(),
                "stage": view.stage(),
                "task": view.task_id(),
                "stream": view.stream(),
                "text": self.row_search_text(rref),
            });
            if let Ok(line) = serde_json::to_string(&val) {
                out.push_str(&line);
                out.push('\n');
            }
        }
        out
    }
}

/// Group expansion rule: manual override wins; otherwise failed groups auto-open.
pub fn is_group_open(group: &TaskGroup, manual: &HashMap<String, bool>, all_open: bool) -> bool {
    if all_open {
        return true;
    }
    if let Some(&override_open) = manual.get(&group.task_id) {
        return override_open;
    }
    group.state == TaskCellState::Failed
}

fn non_empty_opt(s: &str) -> Option<String> {
    if s.is_empty() {
        None
    } else {
        Some(s.to_string())
    }
}

fn row_matches_filter(view: RowView<'_>, f: &LogFilter) -> bool {
    if let Some(target_node) = f.node.as_deref() {
        if target_node == CLUSTER_COLUMN {
            if let Some(n) = view.node() {
                if !n.is_empty() && n != CLUSTER_COLUMN {
                    return false;
                }
            }
        } else if view.node() != Some(target_node) {
            return false;
        }
    }
    if let Some(target_stage) = f.stage.as_deref() {
        if view.stage() != Some(target_stage) {
            return false;
        }
    }
    if let Some(target_task) = f.task.as_deref() {
        if view.task_id() != Some(target_task) {
            return false;
        }
    }
    if let Some(target_stream) = f.stream {
        if view.stream() != Some(target_stream) {
            return false;
        }
    }
    if let Some(min_level) = f.min_level {
        if view.level() < min_level {
            return false;
        }
    }
    !(f.errors_only && view.level() < Level::Warn)
}

fn row_search_text_owned(row: &LogRow) -> String {
    match row.row_kind {
        LogRowKind::Task => row.task_id.clone().unwrap_or_default(),
        LogRowKind::Terminal => {
            let tid = row.task_id.as_deref().unwrap_or("");
            match row.reason.as_deref() {
                Some(reason) if !reason.is_empty() => format!("{tid} {reason}"),
                _ => tid.to_string(),
            }
        }
        LogRowKind::Resource => {
            if let Some(res) = row.resource.as_deref() {
                if let Some(ns) = res.namespace.as_deref().filter(|s| !s.is_empty()) {
                    format!("{} {ns}/{} {}", res.kind, res.name, row.text)
                } else {
                    format!("{} {} {}", res.kind, res.name, row.text)
                }
            } else {
                row.text.clone()
            }
        }
        LogRowKind::OpState => {
            let st = row.state.map_or("", RowState::as_str);
            match row.reason.as_deref() {
                Some(reason) if !reason.is_empty() => format!("{st} {reason}"),
                _ => st.to_string(),
            }
        }
        LogRowKind::Stage => row.text.clone(),
        LogRowKind::Line | LogRowKind::Note => row.text.clone(),
    }
}

fn contains_ci(haystack: &str, needle_lower: &str) -> bool {
    if needle_lower.is_empty() {
        return true;
    }
    if haystack.is_ascii() && needle_lower.is_ascii() {
        let hb = haystack.as_bytes();
        let nb = needle_lower.as_bytes();
        if nb.len() > hb.len() {
            return false;
        }
        return hb.windows(nb.len()).any(|w| w.eq_ignore_ascii_case(nb));
    }
    haystack.to_lowercase().contains(needle_lower)
}

fn view_matches_query(view: RowView<'_>, needle_lower: &str) -> bool {
    match view {
        RowView::Header(g) => contains_ci(&g.task_id, needle_lower),
        RowView::Row(row) => match row.row_kind {
            LogRowKind::Task => row
                .task_id
                .as_deref()
                .is_some_and(|s| contains_ci(s, needle_lower)),
            LogRowKind::Terminal => {
                row.task_id
                    .as_deref()
                    .is_some_and(|s| contains_ci(s, needle_lower))
                    || row
                        .reason
                        .as_deref()
                        .is_some_and(|s| contains_ci(s, needle_lower))
            }
            LogRowKind::Resource => {
                if let Some(res) = row.resource.as_deref() {
                    contains_ci(&res.kind, needle_lower)
                        || res
                            .namespace
                            .as_deref()
                            .is_some_and(|s| contains_ci(s, needle_lower))
                        || contains_ci(&res.name, needle_lower)
                        || contains_ci(&row.text, needle_lower)
                } else {
                    contains_ci(&row.text, needle_lower)
                }
            }
            LogRowKind::OpState => {
                row.state
                    .is_some_and(|s| contains_ci(s.as_str(), needle_lower))
                    || row
                        .reason
                        .as_deref()
                        .is_some_and(|s| contains_ci(s, needle_lower))
            }
            LogRowKind::Stage | LogRowKind::Line | LogRowKind::Note => {
                contains_ci(&row.text, needle_lower)
            }
        },
    }
}

/// Split `text` into `(segment, is_match)` slices for case-insensitive `<mark>` highlighting.
/// Safe on arbitrary UTF-8 strings.
pub fn split_highlight<'a>(text: &'a str, query: &str) -> Vec<(&'a str, bool)> {
    let trimmed = query.trim();
    if text.is_empty() {
        return Vec::new();
    }
    if trimmed.is_empty() {
        return vec![(text, false)];
    }
    if text.is_ascii() && trimmed.is_ascii() {
        let needle = trimmed.to_ascii_lowercase();
        let hb = text.as_bytes();
        let nb = needle.as_bytes();
        if nb.is_empty() || nb.len() > hb.len() {
            return vec![(text, false)];
        }
        let mut parts = Vec::new();
        let mut cursor = 0usize;
        let mut i = 0usize;
        while i + nb.len() <= hb.len() {
            if hb[i..i + nb.len()].eq_ignore_ascii_case(nb) {
                if i > cursor {
                    parts.push((&text[cursor..i], false));
                }
                parts.push((&text[i..i + nb.len()], true));
                i += nb.len();
                cursor = i;
            } else {
                i += 1;
            }
        }
        if cursor < text.len() {
            parts.push((&text[cursor..], false));
        }
        return parts;
    }

    // Unicode-safe fallback mapping lowered chars back to original byte spans.
    let needle_chars: Vec<char> = trimmed.to_lowercase().chars().collect();
    if needle_chars.is_empty() {
        return vec![(text, false)];
    }
    let mut lowered_chars: Vec<(char, usize, usize)> = Vec::new();
    for (byte_start, ch) in text.char_indices() {
        let byte_end = byte_start + ch.len_utf8();
        for lc in ch.to_lowercase() {
            lowered_chars.push((lc, byte_start, byte_end));
        }
    }
    let mut parts = Vec::new();
    let mut cursor = 0usize;
    let mut i = 0usize;
    while i + needle_chars.len() <= lowered_chars.len() {
        let matched = needle_chars
            .iter()
            .enumerate()
            .all(|(k, &nc)| lowered_chars[i + k].0 == nc);
        if matched {
            let start_byte = lowered_chars[i].1;
            let end_byte = lowered_chars[i + needle_chars.len() - 1].2;
            if start_byte > cursor {
                parts.push((&text[cursor..start_byte], false));
            }
            parts.push((&text[start_byte..end_byte], true));
            cursor = end_byte;
            i += needle_chars.len();
        } else {
            i += 1;
        }
    }
    if cursor < text.len() {
        parts.push((&text[cursor..], false));
    }
    parts
}

/* -------------------------- Export Serialization -------------------------- */

/// Serialize event envelopes as `.jsonl` (one JSON object per line).
pub fn serialize_events_jsonl(events: &[Envelope]) -> String {
    if events.is_empty() {
        return String::new();
    }
    let mut out = String::with_capacity(events.len() * 140);
    for ev in events {
        if let Ok(line) = serde_json::to_string(ev) {
            out.push_str(&line);
            out.push('\n');
        }
    }
    out
}

/// Serialize event envelopes as human-readable `.log` lines with UTC RFC 3339 timestamps.
pub fn serialize_events_log_text(events: &[Envelope]) -> String {
    if events.is_empty() {
        return String::new();
    }
    let mut out = String::with_capacity(events.len() * 96);
    for ev in events {
        let ts = ev.ts.format_rfc3339();
        let (level, node, task, text) = match &ev.body {
            Body::OpStarted {
                kind,
                cluster,
                plan_fingerprint,
                kurin,
            } => (
                "INFO",
                "-",
                "-",
                format!("started {kind} cluster={cluster} kurin={kurin} plan={plan_fingerprint}"),
            ),
            Body::PhaseStarted { phase } => {
                ("PHASE", "-", phase.as_str(), "phase started".to_string())
            }
            Body::PhaseDone { phase, ms } => (
                "PHASE",
                "-",
                phase.as_str(),
                format!("phase done in {}", format_precise_ms(*ms as f64)),
            ),
            Body::TaskStart { key, node, .. } => {
                ("INFO", node.as_str(), key.as_str(), "started".to_string())
            }
            Body::TaskSkipped {
                key, node, reason, ..
            } => (
                "SKIP",
                node.as_str(),
                key.as_str(),
                reason.clone().unwrap_or_else(|| "skipped".to_string()),
            ),
            Body::TaskDone { key, node, ms, .. } => (
                "DONE",
                node.as_str(),
                key.as_str(),
                format!("done in {}", format_precise_ms(*ms as f64)),
            ),
            Body::TaskReconciled { key, node, .. } => (
                "RECON",
                node.as_str(),
                key.as_str(),
                "reconciled".to_string(),
            ),
            Body::TaskFailed {
                key, node, reason, ..
            } => ("FAIL", node.as_str(), key.as_str(), reason.clone()),
            Body::TaskWarn { key, node, message } => {
                ("WARN", node.as_str(), key.as_str(), message.clone())
            }
            Body::Log {
                level,
                node,
                task,
                line,
                ..
            } => (
                level_upper(*level),
                node.as_deref().unwrap_or("-"),
                task.as_deref().unwrap_or("-"),
                line.clone(),
            ),
            Body::Resource {
                kind,
                namespace,
                name,
                ready,
                status,
            } => {
                let target = match namespace.as_deref().filter(|s| !s.is_empty()) {
                    Some(ns) => format!("{kind} {ns}/{name}"),
                    None => format!("{kind} {name}"),
                };
                let detail = if status.is_empty() {
                    if *ready {
                        "ready"
                    } else {
                        "not ready"
                    }
                } else {
                    status.as_str()
                };
                (
                    if *ready { "RES" } else { "RES!" },
                    "-",
                    "-",
                    format!("{target} {detail}"),
                )
            }
            Body::ClusterReady => ("DONE", "-", "-", "cluster ready".to_string()),
            Body::OpFinished { result, ms, error } => {
                let r = match result {
                    OpResult::Succeeded => "succeeded",
                    OpResult::Failed => "failed",
                    OpResult::Cancelled => "cancelled",
                };
                let dur = format_precise_ms(*ms as f64);
                let msg = match error.as_deref().filter(|s| !s.is_empty()) {
                    Some(err) => format!("{r} in {dur}: {err}"),
                    None => format!("{r} in {dur}"),
                };
                ("STATE", "-", "-", msg)
            }
        };
        let node = if node.is_empty() { "-" } else { node };
        let _ = writeln!(out, "{ts}  {level:<5}  {node:<12}  {task:<34}  {text}");
    }
    out
}

fn level_upper(level: Level) -> &'static str {
    match level {
        Level::Trace => "TRACE",
        Level::Debug => "DEBUG",
        Level::Info => "INFO",
        Level::Warn => "WARN",
        Level::Error => "ERROR",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kurin_api::events::{OpKind, ENVELOPE_VERSION};

    fn env(seq: u64, body: Body) -> Envelope {
        Envelope {
            v: ENVELOPE_VERSION,
            seq,
            ts: Timestamp::from_millis(1_700_000_000_000 + seq * 10),
            op: "op-test".to_string(),
            body,
        }
    }

    fn all_13_events() -> Vec<Envelope> {
        vec![
            env(
                1,
                Body::OpStarted {
                    kind: OpKind::new("create-cluster"),
                    cluster: "prod".to_string(),
                    plan_fingerprint: "fp123".to_string(),
                    kurin: "0.2.0".to_string(),
                },
            ),
            env(
                2,
                Body::PhaseStarted {
                    phase: "bootstrap".to_string(),
                },
            ),
            env(
                3,
                Body::TaskStart {
                    key: "bootstrap/pkg@cp-1".to_string(),
                    node: "cp-1".to_string(),
                    phase: "bootstrap".to_string(),
                },
            ),
            env(
                4,
                Body::Log {
                    level: Level::Debug,
                    node: Some("cp-1".to_string()),
                    task: Some("bootstrap/pkg@cp-1".to_string()),
                    stream: Stream::Stdout,
                    line: "apt update ok".to_string(),
                },
            ),
            env(
                5,
                Body::TaskWarn {
                    key: "bootstrap/pkg@cp-1".to_string(),
                    node: "cp-1".to_string(),
                    message: "mirror slow".to_string(),
                },
            ),
            env(
                6,
                Body::TaskDone {
                    key: "bootstrap/pkg@cp-1".to_string(),
                    node: "cp-1".to_string(),
                    phase: "bootstrap".to_string(),
                    ms: 1500,
                },
            ),
            env(
                7,
                Body::TaskSkipped {
                    key: "bootstrap/swap@w-1".to_string(),
                    node: "w-1".to_string(),
                    phase: "bootstrap".to_string(),
                    reason: Some("already off".to_string()),
                },
            ),
            env(
                8,
                Body::TaskReconciled {
                    key: "bootstrap/sysctl@w-1".to_string(),
                    node: "w-1".to_string(),
                    phase: "bootstrap".to_string(),
                },
            ),
            env(
                9,
                Body::TaskStart {
                    key: "addons/cni@cp-1".to_string(),
                    node: "cp-1".to_string(),
                    phase: "addons".to_string(),
                },
            ),
            env(
                10,
                Body::Log {
                    level: Level::Error,
                    node: Some("cp-1".to_string()),
                    task: Some("addons/cni@cp-1".to_string()),
                    stream: Stream::Stderr,
                    line: "ImagePullBackOff for cilium".to_string(),
                },
            ),
            env(
                11,
                Body::TaskFailed {
                    key: "addons/cni@cp-1".to_string(),
                    node: "cp-1".to_string(),
                    phase: "addons".to_string(),
                    reason: "timeout".to_string(),
                },
            ),
            env(
                12,
                Body::Resource {
                    kind: "Deployment".to_string(),
                    namespace: Some("kube-system".to_string()),
                    name: "coredns".to_string(),
                    ready: false,
                    status: "0/2 ready".to_string(),
                },
            ),
            env(
                13,
                Body::PhaseDone {
                    phase: "addons".to_string(),
                    ms: 4200,
                },
            ),
            env(14, Body::ClusterReady),
            env(
                15,
                Body::OpFinished {
                    result: OpResult::Failed,
                    ms: 9500,
                    error: Some("addons failed".to_string()),
                },
            ),
        ]
    }

    #[test]
    fn maps_all_13_variants_and_group_expansion_rules() {
        let events = all_13_events();
        let mut model = LogModel::new();
        model.rebuild(&events);

        assert!(model.has_error());
        assert_eq!(model.groups.len(), 4);
        assert_eq!(model.group("bootstrap/pkg@cp-1").unwrap().children.len(), 2);
        // TaskWarn upgraded TaskStart -> Warn, then TaskDone (rank 4) did NOT downgrade Warn (rank 5)!
        assert_eq!(
            model.group("bootstrap/pkg@cp-1").unwrap().state,
            TaskCellState::Warn
        );
        // Failed group auto-opens by default.
        let flat_default = model.flatten_log(&LogFilter::default(), &HashMap::new(), false);
        assert!(flat_default.iter().any(|&r| {
            matches!(model.resolve(r), RowView::Row(row) if row.text.contains("ImagePullBackOff"))
        }));
        // Non-failed group is collapsed by default.
        assert!(!flat_default.iter().any(|&r| {
            matches!(model.resolve(r), RowView::Row(row) if row.text.contains("apt update ok"))
        }));

        // Manual override closes the failed group and opens the warn group.
        let mut manual = HashMap::new();
        manual.insert("addons/cni@cp-1".to_string(), false);
        manual.insert("bootstrap/pkg@cp-1".to_string(), true);
        let flat_manual = model.flatten_log(&LogFilter::default(), &manual, false);
        assert!(!flat_manual.iter().any(|&r| {
            matches!(model.resolve(r), RowView::Row(row) if row.text.contains("ImagePullBackOff"))
        }));
        assert!(flat_manual.iter().any(|&r| {
            matches!(model.resolve(r), RowView::Row(row) if row.text.contains("apt update ok"))
        }));
        assert!(flat_manual.iter().any(|&r| {
            matches!(model.resolve(r), RowView::Row(row) if row.text.contains("mirror slow"))
        }));
    }

    #[test]
    fn filters_search_collapsed_and_find_first_error() {
        let events = all_13_events();
        let mut model = LogModel::new();
        model.rebuild(&events);

        // Search finds text inside a collapsed group (bootstrap/pkg@cp-1).
        let matches = model.search_rows(&LogFilter {
            query: "APT UPDATE".to_string(),
            ..LogFilter::default()
        });
        assert_eq!(matches.len(), 1);
        assert_eq!(matches[0].seq, 4);
        assert_eq!(matches[0].group_id.as_deref(), Some("bootstrap/pkg@cp-1"));

        // Stream + level filter.
        let stderr_err = model.flatten_log(
            &LogFilter {
                stream: Some(Stream::Stderr),
                min_level: Some(Level::Error),
                ..LogFilter::default()
            },
            &HashMap::new(),
            false,
        );
        // Group header for addons/cni@cp-1 + matching stderr error line.
        assert_eq!(stderr_err.len(), 2);

        // Node filter.
        let w1_rows = model.flatten_log(
            &LogFilter {
                node: Some("w-1".to_string()),
                ..LogFilter::default()
            },
            &HashMap::new(),
            false,
        );
        assert_eq!(w1_rows.len(), 4); // 2 headers + 2 terminal rows

        // First error jumps into addons/cni@cp-1.
        let first_err = model.find_first_error(&LogFilter::default()).unwrap();
        assert_eq!(first_err.group_id.as_deref(), Some("addons/cni@cp-1"));
        assert_eq!(first_err.seq, 9); // failed group header seq
    }

    #[test]
    fn highlight_and_serialization() {
        assert_eq!(
            split_highlight("Hello World hello", "hello"),
            vec![("Hello", true), (" World ", false), ("hello", true)]
        );
        assert_eq!(
            split_highlight("部署完成 ERROR 失败", "error"),
            vec![("部署完成 ", false), ("ERROR", true), (" 失败", false)]
        );

        let events = all_13_events();
        let jsonl = serialize_events_jsonl(&events);
        assert_eq!(jsonl.lines().count(), events.len());
        let first: Envelope = serde_json::from_str(jsonl.lines().next().unwrap()).unwrap();
        assert_eq!(first.seq, 1);

        let text = serialize_events_log_text(&events);
        assert_eq!(text.lines().count(), events.len());
        assert!(text.contains(&events[0].ts.format_rfc3339()));
        assert!(text.contains("ImagePullBackOff for cilium"));
        assert!(text.contains("cluster ready"));
        assert!(text.contains("addons failed"));
        assert!(text.contains("Deployment kube-system/coredns 0/2 ready"));
    }

    #[test]
    fn handles_100k_events_quickly_with_exact_row_counts() {
        let count = 100_000usize;
        let mut model = LogModel::new();
        for i in 1..=count {
            let ev = env(
                i as u64,
                Body::Log {
                    level: Level::Info,
                    node: Some("cp-1".to_string()),
                    task: None,
                    stream: Stream::Stdout,
                    line: "ok".to_string(),
                },
            );
            model.append_event(&ev);
        }
        let started = std::time::Instant::now();
        let rows = model.flatten_log(&LogFilter::default(), &HashMap::new(), false);
        let elapsed = started.elapsed();
        assert_eq!(rows.len(), count);
        assert!(
            elapsed.as_secs() < 5,
            "flatten_log over 100k events took too long: {elapsed:?}"
        );
    }
}
