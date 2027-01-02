//! Wire compatibility tests between `kurin-core`/`kurin-ops` and `kurin-api`.

use kurin_api::events::Envelope as ApiEnvelope;
use kurin_api::PlanView as ApiPlanView;
use kurin_core::events::{
    Body as CoreBody, Envelope as CoreEnvelope, Level, OpKind, OpResult, Stream, Timestamp,
    ENVELOPE_VERSION,
};
use kurin_ops::{DriftView, PhaseView, PlanView as OpsPlanView, TaskView};

#[test]
fn every_core_event_body_variant_roundtrips_through_kurin_api() {
    let variants = vec![
        CoreBody::OpStarted {
            kind: OpKind::new("create"),
            cluster: "demo".into(),
            plan_fingerprint: "sha256:abc".into(),
            kurin: "0.6.1".into(),
        },
        CoreBody::PhaseStarted {
            phase: "prepare".into(),
        },
        CoreBody::PhaseDone {
            phase: "prepare".into(),
            ms: 420,
        },
        CoreBody::TaskStart {
            key: "prepare/pkg@cp-1".into(),
            node: "cp-1".into(),
            phase: "prepare".into(),
        },
        CoreBody::TaskSkipped {
            key: "prepare/pkg@cp-1".into(),
            node: "cp-1".into(),
            phase: "prepare".into(),
            reason: None,
        },
        CoreBody::TaskSkipped {
            key: "prepare/pkg@cp-2".into(),
            node: "cp-2".into(),
            phase: "prepare".into(),
            reason: Some("blocked by prepare/init@cp-1".into()),
        },
        CoreBody::TaskDone {
            key: "prepare/pkg@cp-1".into(),
            node: "cp-1".into(),
            phase: "prepare".into(),
            ms: 99,
        },
        CoreBody::TaskReconciled {
            key: "prepare/pkg@cp-1".into(),
            node: "cp-1".into(),
            phase: "prepare".into(),
        },
        CoreBody::TaskFailed {
            key: "prepare/pkg@cp-1".into(),
            node: "cp-1".into(),
            phase: "prepare".into(),
            reason: "exit 1".into(),
        },
        CoreBody::TaskWarn {
            key: "prepare/pkg@cp-1".into(),
            node: "cp-1".into(),
            message: "slow mirror".into(),
        },
        CoreBody::Log {
            level: Level::Trace,
            node: None,
            task: None,
            stream: Stream::Kurin,
            line: "trace line".into(),
        },
        CoreBody::Log {
            level: Level::Debug,
            node: Some("cp-1".into()),
            task: Some("prepare/pkg@cp-1".into()),
            stream: Stream::Stdout,
            line: "stdout line".into(),
        },
        CoreBody::Log {
            level: Level::Error,
            node: Some("w-1".into()),
            task: None,
            stream: Stream::Stderr,
            line: "stderr line".into(),
        },
        CoreBody::Resource {
            kind: "Deployment".into(),
            namespace: Some("kube-system".into()),
            name: "coredns".into(),
            ready: true,
            status: "Available".into(),
        },
        CoreBody::ClusterReady,
        CoreBody::OpFinished {
            result: OpResult::Succeeded,
            ms: 10_000,
            error: None,
        },
        CoreBody::OpFinished {
            result: OpResult::Failed,
            ms: 500,
            error: Some("boom".into()),
        },
        CoreBody::OpFinished {
            result: OpResult::Cancelled,
            ms: 10,
            error: None,
        },
    ];

    // Confirm we covered all 13 variants by discriminant.
    let mut seen = std::collections::BTreeSet::new();
    for (idx, body) in variants.into_iter().enumerate() {
        seen.insert(body.kind());
        let core_env = CoreEnvelope {
            v: ENVELOPE_VERSION,
            seq: (idx + 1) as u64,
            ts: Timestamp::from_millis(1_793_096_100_000 + idx as u64),
            op: "op-wire-test".into(),
            body,
        };
        let core_json = serde_json::to_value(&core_env).expect("serialize core envelope");
        let api_env: ApiEnvelope =
            serde_json::from_value(core_json.clone()).expect("deserialize api envelope");
        assert_eq!(api_env.kind(), core_env.kind());
        let api_json = serde_json::to_value(&api_env).expect("serialize api envelope");
        assert_eq!(api_json, core_json, "mismatch for {}", core_env.kind());

        let back_to_core: CoreEnvelope =
            serde_json::from_value(api_json).expect("deserialize back to core envelope");
        let back_json = serde_json::to_value(&back_to_core).expect("re-serialize core envelope");
        assert_eq!(
            back_json,
            core_json,
            "roundtrip mismatch for {}",
            core_env.kind()
        );
    }
    assert_eq!(seen.len(), 13, "expected all 13 Body variants: {seen:?}");
}

#[test]
fn ops_plan_view_roundtrips_losslessly_through_kurin_api() {
    let ops_plan = OpsPlanView {
        op: "create".into(),
        phases: vec![PhaseView {
            id: "bootstrap".into(),
            label: "Bootstrap control plane".into(),
            tasks: vec![
                TaskView {
                    key: "bootstrap/init@cp-1".into(),
                    node: "cp-1".into(),
                    describe: "Initialize first control plane node".into(),
                    drift: None,
                },
                TaskView {
                    key: "bootstrap/config@cp-1".into(),
                    node: "cp-1".into(),
                    describe: "Write kubeconfig".into(),
                    drift: Some(DriftView::Unchanged),
                },
                TaskView {
                    key: "bootstrap/cni@cp-1".into(),
                    node: "cp-1".into(),
                    describe: "Install CNI".into(),
                    drift: Some(DriftView::WouldChange {
                        reason: "manifest absent".into(),
                    }),
                },
            ],
        }],
    };

    let ops_json = serde_json::to_value(&ops_plan).expect("serialize ops PlanView");
    let api_plan: ApiPlanView =
        serde_json::from_value(ops_json.clone()).expect("deserialize api PlanView");
    let api_json = serde_json::to_value(&api_plan).expect("serialize api PlanView");
    assert_eq!(api_json, ops_json);
}
