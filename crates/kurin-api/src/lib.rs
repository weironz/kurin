//! Pure-serde HTTP wire DTOs and event/plan types shared between
//! `kurin-server` and the WASM frontend (`kurin-ui`).

pub mod addons;
pub mod clusters;
pub mod error;
pub mod events;
pub mod meta;
pub mod operations;
pub mod packages;
pub mod session;
pub mod wizard;

pub use addons::{
    AddonOpBody, CatalogAddon, CatalogResponse, ClusterAddonsView, PlanQuery, PlanSubmitted,
};
pub use clusters::{
    AddNodeBody, AddNodesBody, ArchiveResponse, ClusterDetail, ClusterDriftView, ClusterList,
    ClusterView, ConfigSummaryView, ConfigView, CreateCluster, DesiredNodeView, EphemeralSshBody,
    ImportKubeconfigBody, Imported, ObservedNodeView, RefreshResponse, RevisionSummary, SaveConfig,
    Saved, SnapshotView, SyncClusterResponse, UpdateKubeconfigBody, VersionDriftView,
};
pub use error::{
    Diagnostic, ErrorEnvelope, Label, CODE_CONFLICT, CODE_FORBIDDEN_HOST, CODE_INTERNAL,
    CODE_INVALID_REQUEST, CODE_NOT_FOUND, CODE_TOO_MANY_REQUESTS, CODE_UNAUTHORIZED,
    CODE_UNAVAILABLE, CODE_VALIDATION_FAILED,
};
pub use meta::{CapabilityRow, MetaResponse};
pub use operations::{
    DriftView, EventsQuery, ListQuery, LogPageView, LogsQuery, OperationList, OperationSubmitted,
    OperationView, PhaseView, PlanView, PrecheckCheckRow, PrecheckReportResult, SubmitBody,
    TaskView,
};
pub use packages::{CreateBaseBody, ImportPackageBody, PackageList, PackageView, PushBody};
pub use session::{
    AuthMethodsResponse, ChangePasswordRequest, ChangePasswordResponse, Healthz, LoginRequest,
    SessionInfo,
};
pub use wizard::{
    NodeBody, ParseNodesBody, ParsedNode, ParsedNodes, ProbeBody, ProbeFacts, ProbeResponse,
    RenderBody, RenderedConfig, SshBody, ValidResponse, ValidateBody,
};

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use serde_json::json;

    use super::events::{
        Body, Envelope, Level, OpKind, OpResult, Stream, Timestamp, ENVELOPE_VERSION,
    };
    use super::*;

    #[test]
    fn timestamp_formats_rfc3339_and_hms_ms() {
        assert_eq!(Timestamp(0).format_rfc3339(), "1970-01-01T00:00:00.000Z");
        assert_eq!(Timestamp(0).format_hms_ms(), "00:00:00.000");

        // 2024-02-29T23:59:59.456Z (leap day)
        // Days from 1970-01-01 to 2024-02-29:
        // 54 years * 365 + 13 leap years (72,76,80,84,88,92,96,00,04,08,12,16,20) + 31 (Jan) + 28 = 19782
        let leap_ms = 19_782u64 * 86_400_000 + (23 * 3600 + 59 * 60 + 59) * 1000 + 456;
        assert_eq!(
            Timestamp(leap_ms).format_rfc3339(),
            "2024-02-29T23:59:59.456Z"
        );
        assert_eq!(Timestamp(leap_ms).format_hms_ms(), "23:59:59.456");

        // 2026-10-27T10:15:00.123Z -> 1_793_096_100_123 ms
        let ts_2026 = Timestamp(1_793_096_100_123);
        assert_eq!(ts_2026.format_rfc3339(), "2026-10-27T10:15:00.123Z");
        assert_eq!(ts_2026.format_hms_ms(), "10:15:00.123");

        // 2027-01-02T02:31:01.007Z -> 1_798_857_061_007 ms
        let ts_2027 = Timestamp(1_798_857_061_007);
        assert_eq!(ts_2027.format_rfc3339(), "2027-01-02T02:31:01.007Z");
        assert_eq!(ts_2027.format_hms_ms(), "02:31:01.007");
    }

    #[test]
    fn meta_parsed_capabilities_extracts_rows_and_ignores_invalid_values() {
        let meta = MetaResponse {
            version: "0.6.1".into(),
            components: BTreeMap::from([("kubernetes".into(), "1.33.1".into())]),
            capabilities: json!([
                {
                    "id": "cni/calico",
                    "kind": "cni",
                    "distributions": ["k8s", "k3s"],
                    "archs": ["amd64", "arm64"],
                    "offline": "bundle",
                    "zones": ["global", "cn"],
                    "ops": ["create"]
                },
                {
                    "id": "minimal/row",
                    "kind": "other"
                },
                "not-an-object"
            ]),
        };

        let rows = meta.parsed_capabilities();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].id, "cni/calico");
        assert_eq!(rows[0].distributions, vec!["k8s", "k3s"]);
        assert_eq!(rows[0].offline, "bundle");
        assert_eq!(rows[1].id, "minimal/row");
        assert!(rows[1].archs.is_empty());

        let non_array = MetaResponse {
            capabilities: json!({"unexpected": true}),
            ..meta
        };
        assert!(non_array.parsed_capabilities().is_empty());
    }

    #[test]
    fn serde_roundtrips_preserve_wire_shapes() {
        let session = SessionInfo {
            expires_at: "2027-01-03T00:00:00Z".into(),
            version: "0.6.1".into(),
            username: None,
            auth_method: None,
            password_configured: None,
        };
        let session_json = serde_json::to_value(&session).unwrap();
        assert_eq!(
            session_json,
            json!({"expiresAt": "2027-01-03T00:00:00Z", "version": "0.6.1"})
        );
        assert_eq!(
            serde_json::from_value::<SessionInfo>(session_json).unwrap(),
            session
        );

        let err = ErrorEnvelope {
            code: CODE_VALIDATION_FAILED.into(),
            message: "bad".into(),
            diagnostics: vec![],
        };
        let err_json = serde_json::to_value(&err).unwrap();
        assert!(err_json.get("diagnostics").is_none());
        assert_eq!(
            serde_json::from_value::<ErrorEnvelope>(err_json).unwrap(),
            err
        );

        let env = Envelope {
            v: ENVELOPE_VERSION,
            seq: 42,
            ts: Timestamp(1_793_096_100_123),
            op: "op-1".into(),
            body: Body::OpStarted {
                kind: OpKind::new("create"),
                cluster: "demo".into(),
                plan_fingerprint: "abc".into(),
                kurin: "0.6.1".into(),
            },
        };
        assert_eq!(env.kind(), "op-started");
        let env_json = serde_json::to_value(&env).unwrap();
        assert_eq!(env_json["body"]["type"], "op-started");
        assert_eq!(serde_json::from_value::<Envelope>(env_json).unwrap(), env);

        let finished = Body::OpFinished {
            result: OpResult::Succeeded,
            ms: 123,
            error: None,
        };
        let finished_json = serde_json::to_value(&finished).unwrap();
        assert_eq!(
            finished_json,
            json!({"type": "op-finished", "result": "succeeded", "ms": 123, "error": null})
        );
        assert_eq!(
            serde_json::from_value::<Body>(finished_json).unwrap(),
            finished
        );

        let log = Body::Log {
            level: Level::Warn,
            node: Some("cp-1".into()),
            task: None,
            stream: Stream::Stderr,
            line: "heads up".into(),
        };
        assert_eq!(log.level(), Level::Warn);
        assert_eq!(log.node(), Some("cp-1"));
        assert_eq!(
            serde_json::from_value::<Body>(serde_json::to_value(&log).unwrap()).unwrap(),
            log
        );

        let detail = ClusterDetail {
            cluster: ClusterView {
                name: "demo".into(),
                lifecycle: "active".into(),
                current_rev: 2,
                created_at: "t1".into(),
                updated_at: "t2".into(),
                distribution: "k3s".into(),
                kubernetes_version: "v1.33.1".into(),
                observed_version: None,
                has_kubeconfig: false,
                has_ssh: true,
                access_mode: "ssh".into(),
                kubeconfig_server: None,
                drift: None,
                nodes_ready: Some(1),
                nodes_total: Some(1),
                health: "healthy".into(),
                cert_min_days: Some(364),
                observed_at: Some("t2".into()),
                collect_error: None,
                active_operation: None,
            },
            snapshot: None,
            revisions: vec![RevisionSummary {
                rev: 2,
                sha256: "deadbeef".into(),
                created_at: "t2".into(),
                note: None,
            }],
            desired_nodes: vec![DesiredNodeView {
                name: "cp-1".into(),
                address: "10.0.0.1".into(),
                role: "control-plane".into(),
                internal_address: None,
                arch: None,
            }],
            observed_nodes: vec![ObservedNodeView {
                name: "cp-1".into(),
                ready: true,
                roles: "control-plane".into(),
                version: None,
                internal_ip: None,
                os_image: None,
                arch: Some("amd64".into()),
                cpu_cores: Some(4),
                memory_mb: Some(8192),
            }],
            config_summary: ConfigSummaryView {
                distribution: "k3s".into(),
                kubernetes_version: "1.33.1".into(),
                runtime: "containerd".into(),
                zone: None,
                cni: "flannel".into(),
                pod_cidr: "10.42.0.0/16".into(),
                service_cidr: "10.43.0.0/16".into(),
                ha_mode: "kube-vip".into(),
                vip: None,
            },
        };
        let detail_json = serde_json::to_value(&detail).unwrap();
        assert_eq!(detail_json["name"], "demo");
        assert!(detail_json["desired_nodes"][0].get("arch").is_none());
        assert_eq!(
            serde_json::from_value::<ClusterDetail>(detail_json).unwrap(),
            detail
        );

        let plan = PlanView {
            op: "create".into(),
            phases: vec![PhaseView {
                id: "prepare".into(),
                label: "Prepare".into(),
                tasks: vec![
                    TaskView {
                        key: "prepare/pkg@cp-1".into(),
                        node: "cp-1".into(),
                        describe: "install".into(),
                        drift: Some(DriftView::Unchanged),
                    },
                    TaskView {
                        key: "prepare/cfg@cp-1".into(),
                        node: "cp-1".into(),
                        describe: "configure".into(),
                        drift: Some(DriftView::WouldChange {
                            reason: "missing".into(),
                        }),
                    },
                ],
            }],
        };
        let plan_json = serde_json::to_value(&plan).unwrap();
        assert_eq!(plan_json["phases"][0]["tasks"][0]["drift"], "unchanged");
        assert_eq!(
            plan_json["phases"][0]["tasks"][1]["drift"],
            json!({"would-change": {"reason": "missing"}})
        );
        assert_eq!(serde_json::from_value::<PlanView>(plan_json).unwrap(), plan);

        let precheck = PrecheckReportResult {
            checks: vec![PrecheckCheckRow {
                node: "cp-1".into(),
                check: "mem".into(),
                status: "pass".into(),
                detail: "8 GiB".into(),
            }],
            failed: 0,
            warned: 0,
        };
        assert_eq!(
            serde_json::from_value::<PrecheckReportResult>(
                serde_json::to_value(&precheck).unwrap()
            )
            .unwrap(),
            precheck
        );

        let op_sub = OperationSubmitted {
            operation: "op-1".into(),
            state: "queued".into(),
            cluster: Some("demo".into()),
        };
        let op_sub_json = serde_json::to_value(&op_sub).unwrap();
        assert_eq!(
            serde_json::from_value::<OperationSubmitted>(op_sub_json).unwrap(),
            op_sub
        );
    }
}
