//! Kurin built-in components and the planner that assembles them into a plan.

#![allow(clippy::result_large_err)]

pub mod addon;
pub mod certs;
pub mod component;
pub mod discover;
pub mod etcd;
pub mod import;
pub mod live;
pub mod plan;
pub mod precheck;
pub mod seed;
pub mod status;
pub mod tasks;
pub mod teardown;
pub mod templates;
pub mod upgrade;

/// Helpers shared by the crate's unit tests.
#[cfg(test)]
pub(crate) mod test_util {
    use std::sync::Arc;

    use kurin_config::Cluster;
    use kurin_core::facts::FactsTable;
    use kurin_core::plan::Plan;
    use kurin_core::run::{ArtifactSources, RunContext};

    /// A run context for tests: embedded manifest, global zone, in-memory
    /// blackboard, no persistence.
    pub(crate) fn run() -> Arc<RunContext> {
        Arc::new(RunContext::new(
            "test-op",
            "test-cluster",
            ArtifactSources::embedded(),
        ))
    }

    /// A run context for tests of `cluster`, with synthetic facts so the
    /// planner can resolve per-node arches.
    pub(crate) fn run_for(cluster: &Cluster) -> Arc<RunContext> {
        let facts = FactsTable::synthetic(cluster).expect("synthetic facts");
        Arc::new(
            RunContext::new("test-op", &cluster.name, ArtifactSources::embedded())
                .with_facts(facts),
        )
    }

    /// Build the create plan for `cluster` through the real planner.
    pub(crate) fn plan_for(cluster: &Cluster) -> Plan {
        let run = run_for(cluster);
        crate::plan::build(cluster, &run)
            .unwrap_or_else(|e| panic!("plan builds for {}: {e:?}", cluster.name))
    }

    /// Artifact sources whose run manifest is the embedded table with
    /// `edit` applied to its JSON (tests re-pin or drop an entry the way a
    /// dynamic manifest would).
    pub(crate) fn sources_with_manifest(
        edit: impl FnOnce(&mut serde_json::Value),
    ) -> ArtifactSources {
        let mut json: serde_json::Value =
            serde_json::from_str(kurin_artifact::artifact::MANIFEST_JSON)
                .expect("the embedded manifest parses");
        edit(&mut json);
        ArtifactSources {
            manifest_json: Some(json.to_string()),
            ..ArtifactSources::embedded()
        }
    }

    /// [`sources_with_manifest`] re-pinning `pause` to `version` — what a
    /// newer Kubernetes release's kubeadm image list does to the manifest.
    pub(crate) fn pause_pinned_sources(version: &str) -> ArtifactSources {
        sources_with_manifest(|json| {
            let pause = json["artifacts"]
                .as_array_mut()
                .expect("manifest artifacts are an array")
                .iter_mut()
                .find(|e| e["name"] == "pause")
                .expect("the embedded manifest has a pause entry");
            pause["version"] = version.into();
        })
    }

    /// Build the create plan for `cluster` over explicit `sources` (a run
    /// manifest under test), with the same synthetic facts as
    /// [`plan_for`].
    pub(crate) fn plan_for_sources(cluster: &Cluster, sources: ArtifactSources) -> Plan {
        let facts = FactsTable::synthetic(cluster).expect("synthetic facts");
        let run = Arc::new(RunContext::new("test-op", &cluster.name, sources).with_facts(facts));
        crate::plan::build(cluster, &run)
            .unwrap_or_else(|e| panic!("plan builds for {}: {e:?}", cluster.name))
    }

    /// The content `task` writes to `path` when applied. A recording
    /// session accepts every command, so the rendered payload is what is
    /// under test, not the remote state.
    pub(crate) async fn applied_file(task: &dyn kurin_core::engine::Task, path: &str) -> String {
        struct Recording {
            files: std::sync::Mutex<std::collections::BTreeMap<String, Vec<u8>>>,
        }
        #[async_trait::async_trait]
        impl kurin_core::engine::Session for Recording {
            async fn exec(&self, _command: &str) -> miette::Result<kurin_core::engine::ExecOutput> {
                Ok(kurin_core::engine::ExecOutput {
                    exit_code: 0,
                    stdout: String::new(),
                    stderr: String::new(),
                })
            }
            async fn write_file(&self, path: &str, contents: &[u8]) -> miette::Result<()> {
                self.files
                    .lock()
                    .unwrap()
                    .insert(path.to_string(), contents.to_vec());
                Ok(())
            }
            async fn file_sha256(&self, _path: &str) -> miette::Result<Option<String>> {
                Ok(None)
            }
            async fn service_active(&self, _name: &str) -> miette::Result<bool> {
                Ok(true)
            }
        }
        let session = Recording {
            files: std::sync::Mutex::new(std::collections::BTreeMap::new()),
        };
        task.apply(&session).await.expect("task applies");
        let mut files = session.files.into_inner().unwrap();
        String::from_utf8(
            files
                .remove(path)
                .unwrap_or_else(|| panic!("{path} was not written")),
        )
        .expect("payload is utf-8")
    }

    /// The task ids of one phase, in plan order.
    pub(crate) fn phase_ids(plan: &Plan, phase: &str) -> Vec<String> {
        plan.phase_groups()
            .into_iter()
            .find(|g| g.phase.id == phase)
            .map(|g| g.tasks.iter().map(|t| t.task.id()).collect())
            .unwrap_or_default()
    }
}
