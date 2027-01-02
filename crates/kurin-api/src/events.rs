//! Pure-serde mirror of `kurin_core::events` (no OS or time-crate dependencies).

use std::fmt;

use serde::{Deserialize, Serialize};

/// Envelope schema version written by Kurin.
pub const ENVELOPE_VERSION: u8 = 2;

/// UTC timestamp in milliseconds since the Unix epoch.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default, Serialize, Deserialize,
)]
#[serde(transparent)]
pub struct Timestamp(pub u64);

impl Timestamp {
    /// Wrap an epoch-millisecond value.
    pub fn from_millis(ms: u64) -> Self {
        Self(ms)
    }

    /// Epoch milliseconds.
    pub fn millis(self) -> u64 {
        self.0
    }

    /// Convert epoch milliseconds to `(year, month, day, hour, minute, second, ms)` in UTC
    /// using Howard Hinnant's `civil_from_days` algorithm (pure integer math).
    fn ymd_hms_ms(&self) -> (i64, u32, u32, u32, u32, u32, u32) {
        let total_secs = self.0 / 1000;
        let ms = (self.0 % 1000) as u32;
        let days = (total_secs / 86_400) as i64;
        let day_secs = (total_secs % 86_400) as u32;
        let hour = day_secs / 3600;
        let minute = (day_secs % 3600) / 60;
        let second = day_secs % 60;

        let z = days + 719_468;
        let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
        let doe = (z - era * 146_097) as u64;
        let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
        let y = yoe as i64 + era * 400;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
        let mp = (5 * doy + 2) / 153;
        let d = doy - (153 * mp + 2) / 5 + 1;
        let m = if mp < 10 { mp + 3 } else { mp - 9 };
        let y = if m <= 2 { y + 1 } else { y };
        (y, m as u32, d as u32, hour, minute, second, ms)
    }

    /// Format as RFC 3339 UTC with fixed millisecond precision (`YYYY-MM-DDTHH:MM:SS.mmmZ`).
    pub fn format_rfc3339(&self) -> String {
        let (y, m, d, hour, minute, second, ms) = self.ymd_hms_ms();
        format!("{y:04}-{m:02}-{d:02}T{hour:02}:{minute:02}:{second:02}.{ms:03}Z")
    }

    /// Format as compact UTC wall-clock time with milliseconds (`HH:MM:SS.mmm`).
    pub fn format_hms_ms(&self) -> String {
        let (_, _, _, hour, minute, second, ms) = self.ymd_hms_ms();
        format!("{hour:02}:{minute:02}:{second:02}.{ms:03}")
    }
}

impl fmt::Display for Timestamp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.format_rfc3339())
    }
}

/// Log severity, ordered `Trace < Debug < Info < Warn < Error`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Level {
    Trace,
    Debug,
    Info,
    Warn,
    Error,
}

impl Level {
    /// Lowercase wire name.
    pub fn as_str(self) -> &'static str {
        match self {
            Level::Trace => "trace",
            Level::Debug => "debug",
            Level::Info => "info",
            Level::Warn => "warn",
            Level::Error => "error",
        }
    }

    /// Parse a severity name (case-insensitive, accepts `"warning"`).
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "trace" => Some(Level::Trace),
            "debug" => Some(Level::Debug),
            "info" => Some(Level::Info),
            "warn" | "warning" => Some(Level::Warn),
            "error" => Some(Level::Error),
            _ => None,
        }
    }
}

impl fmt::Display for Level {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Which stream a log line belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Stream {
    Kurin,
    Stdout,
    Stderr,
}

/// Terminal state of an operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum OpResult {
    Succeeded,
    Failed,
    Cancelled,
}

/// Operation kind (`create-cluster`, `upgrade`, ...).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct OpKind(pub String);

impl OpKind {
    /// Name the operation.
    pub fn new(kind: impl Into<String>) -> Self {
        Self(kind.into())
    }

    /// Borrow the wire name.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for OpKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// One observable event body. Field names are snake_case on the wire; the
/// `type` tag is kebab-case.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum Body {
    OpStarted {
        kind: OpKind,
        cluster: String,
        plan_fingerprint: String,
        kurin: String,
    },
    PhaseStarted {
        phase: String,
    },
    PhaseDone {
        phase: String,
        ms: u64,
    },
    TaskStart {
        key: String,
        node: String,
        phase: String,
    },
    TaskSkipped {
        key: String,
        node: String,
        phase: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
    TaskDone {
        key: String,
        node: String,
        phase: String,
        ms: u64,
    },
    TaskReconciled {
        key: String,
        node: String,
        phase: String,
    },
    TaskFailed {
        key: String,
        node: String,
        phase: String,
        reason: String,
    },
    TaskWarn {
        key: String,
        node: String,
        message: String,
    },
    Log {
        level: Level,
        node: Option<String>,
        task: Option<String>,
        stream: Stream,
        line: String,
    },
    Resource {
        kind: String,
        namespace: Option<String>,
        name: String,
        ready: bool,
        status: String,
    },
    ClusterReady,
    OpFinished {
        result: OpResult,
        ms: u64,
        error: Option<String>,
    },
}

impl Body {
    /// Stable kebab-case discriminant, matching the JSON `type` field.
    pub fn kind(&self) -> &'static str {
        match self {
            Body::OpStarted { .. } => "op-started",
            Body::PhaseStarted { .. } => "phase-started",
            Body::PhaseDone { .. } => "phase-done",
            Body::TaskStart { .. } => "task-start",
            Body::TaskSkipped { .. } => "task-skipped",
            Body::TaskDone { .. } => "task-done",
            Body::TaskReconciled { .. } => "task-reconciled",
            Body::TaskFailed { .. } => "task-failed",
            Body::TaskWarn { .. } => "task-warn",
            Body::Log { .. } => "log",
            Body::Resource { .. } => "resource",
            Body::ClusterReady => "cluster-ready",
            Body::OpFinished { .. } => "op-finished",
        }
    }

    /// Severity used for level filtering and rendering.
    pub fn level(&self) -> Level {
        match self {
            Body::Log { level, .. } => *level,
            Body::TaskFailed { .. } => Level::Error,
            Body::TaskWarn { .. } => Level::Warn,
            _ => Level::Info,
        }
    }

    /// Node this body belongs to, when it belongs to one.
    pub fn node(&self) -> Option<&str> {
        match self {
            Body::TaskStart { node, .. }
            | Body::TaskSkipped { node, .. }
            | Body::TaskDone { node, .. }
            | Body::TaskReconciled { node, .. }
            | Body::TaskFailed { node, .. }
            | Body::TaskWarn { node, .. } => Some(node),
            Body::Log { node, .. } => node.as_deref(),
            _ => None,
        }
    }
}

/// One event envelope: schema version, monotonic sequence, UTC timestamp,
/// operation id and the body.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Envelope {
    pub v: u8,
    pub seq: u64,
    pub ts: Timestamp,
    pub op: String,
    pub body: Body,
}

impl Envelope {
    /// Stable kebab-case body discriminant.
    pub fn kind(&self) -> &'static str {
        self.body.kind()
    }
}
