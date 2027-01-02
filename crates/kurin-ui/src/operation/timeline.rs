//! Unified operation timeline owning [`OperationEventStore`], [`GridModel`],
//! [`LogModel`], and the latest `Body::Resource` readiness table.

use std::collections::BTreeMap;

use kurin_api::events::{Body, Envelope, Timestamp};

use crate::operation::grid::GridModel;
use crate::operation::logmodel::LogModel;
use crate::operation::store::OperationEventStore;

/// Latest readiness state for one Kubernetes resource (`kind|ns|name` keyed by max `seq`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResourceRow {
    pub seq: u64,
    pub ts: Timestamp,
    pub kind: String,
    pub namespace: Option<String>,
    pub name: String,
    pub ready: bool,
    pub status: String,
}

/// Summary of what derived views changed after inserting events.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TimelineUpdate {
    pub added: usize,
    pub grid_changed: bool,
    pub resources_changed: bool,
    pub op_finished: bool,
}

/// Single source of truth for an operation's live and historical events.
#[derive(Debug, Default)]
pub struct OperationTimeline {
    pub store: OperationEventStore,
    pub grid: GridModel,
    pub log_model: LogModel,
    pub resources: BTreeMap<String, ResourceRow>,
}

impl OperationTimeline {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn clear(&mut self) {
        self.store.clear();
        self.grid.clear();
        self.log_model.clear();
        self.resources.clear();
    }

    /// Insert a single event (fast path for SSE).
    pub fn insert_one(&mut self, ev: Envelope) -> TimelineUpdate {
        let is_finished = matches!(ev.body, Body::OpFinished { .. });
        let res = self.store.insert_one(ev);
        if res.added == 0 {
            return TimelineUpdate::default();
        }
        if res.prepended {
            self.rebuild();
            return TimelineUpdate {
                added: 1,
                grid_changed: true,
                resources_changed: true,
                op_finished: is_finished,
            };
        }
        let last = self.store.events().last().expect("just inserted");
        let grid_changed = self.grid.apply_event(last);
        self.log_model.append_event(last);
        let resources_changed = apply_resource(&mut self.resources, last);
        TimelineUpdate {
            added: 1,
            grid_changed,
            resources_changed,
            op_finished: is_finished,
        }
    }

    /// Insert a batch of events, updating incrementally on tail appends or rebuilding on prepend.
    pub fn insert(&mut self, incoming: impl IntoIterator<Item = Envelope>) -> TimelineUpdate {
        let res = self.store.insert(incoming);
        if res.added == 0 {
            return TimelineUpdate::default();
        }
        if res.prepended {
            self.rebuild();
            let op_finished = self
                .store
                .events()
                .iter()
                .any(|e| matches!(e.body, Body::OpFinished { .. }));
            return TimelineUpdate {
                added: res.added,
                grid_changed: true,
                resources_changed: true,
                op_finished,
            };
        }

        let all = self.store.events();
        let start = all.len() - res.added;
        let mut grid_changed = false;
        let mut resources_changed = false;
        let mut op_finished = false;
        for ev in &all[start..] {
            if self.grid.apply_event(ev) {
                grid_changed = true;
            }
            self.log_model.append_event(ev);
            if apply_resource(&mut self.resources, ev) {
                resources_changed = true;
            }
            if matches!(ev.body, Body::OpFinished { .. }) {
                op_finished = true;
            }
        }
        TimelineUpdate {
            added: res.added,
            grid_changed,
            resources_changed,
            op_finished,
        }
    }

    /// Rebuild all derived views from the sorted event store.
    pub fn rebuild(&mut self) {
        let events = self.store.events();
        self.grid.clear();
        self.log_model.rebuild(events);
        self.resources.clear();
        for ev in events {
            let _ = self.grid.apply_event(ev);
            let _ = apply_resource(&mut self.resources, ev);
        }
    }
}

fn apply_resource(resources: &mut BTreeMap<String, ResourceRow>, ev: &Envelope) -> bool {
    let Body::Resource {
        kind,
        namespace,
        name,
        ready,
        status,
    } = &ev.body
    else {
        return false;
    };
    let ns = namespace.as_deref().unwrap_or("");
    let key = format!("{kind}|{ns}|{name}");
    let should_replace = resources
        .get(&key)
        .is_none_or(|existing| ev.seq > existing.seq);
    if !should_replace {
        return false;
    }
    resources.insert(
        key,
        ResourceRow {
            seq: ev.seq,
            ts: ev.ts,
            kind: kind.clone(),
            namespace: namespace.clone(),
            name: name.clone(),
            ready: *ready,
            status: status.clone(),
        },
    );
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use kurin_api::events::ENVELOPE_VERSION;

    fn res_env(seq: u64, ready: bool, status: &str) -> Envelope {
        Envelope {
            v: ENVELOPE_VERSION,
            seq,
            ts: Timestamp::from_millis(1_700_000_000_000 + seq),
            op: "op-1".to_string(),
            body: Body::Resource {
                kind: "Deployment".to_string(),
                namespace: Some("kube-system".to_string()),
                name: "coredns".to_string(),
                ready,
                status: status.to_string(),
            },
        }
    }

    #[test]
    fn resource_table_keeps_latest_by_seq_across_prepend() {
        let mut tl = OperationTimeline::new();
        let u1 = tl.insert([res_env(10, true, "2/2 ready")]);
        assert!(u1.resources_changed);
        let u2 = tl.insert([res_env(2, false, "0/2 ready")]);
        assert!(u2.resources_changed); // rebuild
        let row = tl.resources.get("Deployment|kube-system|coredns").unwrap();
        assert_eq!(row.seq, 10);
        assert!(row.ready);
        assert_eq!(row.status, "2/2 ready");
    }
}
