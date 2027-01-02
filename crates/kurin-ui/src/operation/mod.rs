//! Operation event store, stage×node progress grid, virtualized log model,
//! resource readiness table, and shared operation display helpers.

pub mod grid;
pub mod log_console;
pub mod logmodel;
pub mod progress_grid;
pub mod resource_table;
pub mod store;
pub mod timeline;

use std::cell::RefCell;
use std::rc::Rc;

use crate::i18n::t;
use timeline::OperationTimeline;

/// Shared handle to an [`OperationTimeline`] for Dioxus component props.
/// Equality compares pointer identity so passing it never clones 100k events.
#[derive(Clone)]
pub struct TimelineHandle(pub Rc<RefCell<OperationTimeline>>);

impl TimelineHandle {
    pub fn new(timeline: OperationTimeline) -> Self {
        Self(Rc::new(RefCell::new(timeline)))
    }
}

impl PartialEq for TimelineHandle {
    fn eq(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
    }
}

/// Tag color matching `components::primitives::Tag` for an operation state.
pub fn operation_state_color(state: &str) -> &'static str {
    match state {
        "queued" => "blue",
        "running" => "processing",
        "succeeded" => "green",
        "failed" => "red",
        "cancelled" | "interrupted" => "orange",
        _ => "default",
    }
}

/// Localized label for an operation state string.
pub fn operation_state_label(state: &str) -> String {
    let key = match state {
        "queued" => "operation.state.queued",
        "running" => "operation.state.running",
        "succeeded" => "operation.state.succeeded",
        "failed" => "operation.state.failed",
        "cancelled" => "operation.state.cancelled",
        "interrupted" => "operation.state.interrupted",
        _ => return state.to_string(),
    };
    t(key)
}

/// Localized label for an operation kind string.
pub fn operation_kind_label(kind: &str) -> String {
    let key = match kind {
        "create" | "create-cluster" => "operation.kind.create",
        "add-nodes" => "operation.kind.add-nodes",
        "delete-node" => "operation.kind.delete-node",
        "delete-cluster" => "operation.kind.delete-cluster",
        "upgrade" => "operation.kind.upgrade",
        "certs-renew" => "operation.kind.certs-renew",
        "precheck" => "operation.kind.precheck",
        "artifact" => "operation.kind.artifact",
        "package" => "operation.kind.package",
        "unknown" => "operation.kind.unknown",
        _ => return kind.to_string(),
    };
    t(key)
}

/// Whether an operation state is still active (not terminal).
pub fn is_operation_active(state: &str) -> bool {
    matches!(state, "queued" | "running")
}
