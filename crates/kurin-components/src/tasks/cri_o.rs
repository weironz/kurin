//! tasks/cri_o: the CRI-O lane of the kubeadm track
//! (`kubernetes.runtime = "crio"`).
//!
//! [`runtime_tasks`] returns only the CRI-O-specific prepare tasks; the
//! integrator's plan branch skips `ContainerdConfig`/`ContainerdUnit` for
//! this runtime and points kubeadm's `criSocket` at [`CRIO_SOCKET`]. CRI-O
//! needs no separate runc/containerd artifacts: the static release package
//! carries `crio`, `pinns`, `crictl` and the runtime helpers (`crun`, `runc`,
//! `conmon`, `conmonrs`).
//!
//! Task layout (all `Prepare`):
//! - [`CrioInstall`]: fetch the pinned `crio` artifact (online cache or
//!   offline bundle) and lay the package out on the node.
//! - [`CrioConfig`]: render `/etc/crio/crio.conf.d/10-kurin.conf` (pinned
//!   pause image, helper paths, systemd cgroup manager).
//! - [`CrioUnit`]: install and `systemctl enable --now crio.service`.
//!
//! The three tasks land in one parallel stage (same shape as the containerd
//! lane): each one is idempotent and safe to run before its siblings, the
//! config task only restarts a crio that is already running, and the unit
//! task starts the daemon with whatever config is on disk at that point.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use kurin_config::{Cluster, Node, NodeRole};
use miette::Result;

use crate::component::pause_image_from_manifest;
use crate::tasks::prepare::sha256_hex;
use crate::templates;
use kurin_artifact::artifact::{ArtifactManifest, ArtifactSpec, ArtifactStore};
use kurin_core::engine::{Drift, Outcome, Session, Stage, Task};
use kurin_core::run::RunContext;

/// Socket kubeadm's `criSocket` must point at for this runtime. The
/// integrator's kubeadm template uses it (template variable `runtime_socket`).
pub const CRIO_SOCKET: &str = "unix:///run/crio/crio.sock";
/// Rendered by [`CrioConfig`]; loaded after the package defaults.
pub const CRIO_DROPIN: &str = "/etc/crio/crio.conf.d/10-kurin.conf";
/// Rendered by [`CrioUnit`].
pub const CRIO_UNIT: &str = "/etc/systemd/system/crio.service";
/// Where kurin's install pass parks the uploaded package on the node.
const REMOTE_TARBALL: &str = "/tmp/kurin-crio.tar.gz";

/// Install commands for the static release package (layout `cri-o/bin/*`,
/// `cri-o/contrib/*`, `cri-o/etc/*`). Mirrors upstream's own `install`
/// script but with every path pinned: main binaries under `/usr/local/bin`
/// (what [`CRIO_UNIT`] execs), OCI helpers under `/usr/local/libexec/crio`
/// (what [`CRIO_DROPIN`] references). CNI plugins are NOT taken from this
/// package — the `cni-plugins` artifact owns `/opt/cni/bin`.
const INSTALL_SCRIPT: &str = r#"set -e
pkg=/tmp/kurin-crio-pkg
rm -rf "$pkg"
mkdir -p "$pkg" /usr/local/bin /usr/local/libexec/crio /etc/crio/crio.conf.d /etc/containers/registries.conf.d
tar -xzf /tmp/kurin-crio.tar.gz -C "$pkg"
install -m 0755 -t /usr/local/bin "$pkg"/cri-o/bin/crio "$pkg"/cri-o/bin/pinns "$pkg"/cri-o/bin/crictl
install -m 0755 -t /usr/local/libexec/crio "$pkg"/cri-o/bin/conmon "$pkg"/cri-o/bin/conmonrs "$pkg"/cri-o/bin/crun "$pkg"/cri-o/bin/runc
install -m 0644 -t /etc/crio "$pkg"/cri-o/contrib/policy.json
install -m 0644 -t /etc/containers/registries.conf.d "$pkg"/cri-o/contrib/registries.conf
install -m 0644 "$pkg"/cri-o/etc/crictl.yaml /etc/crictl.yaml
rm -rf "$pkg" /tmp/kurin-crio.tar.gz
"#;

/// CRI-O-specific tasks with their stage assignment, for the integrator's
/// runtime branch in `plan.rs`. All are `Prepare` and per node; LB nodes
/// are not part of the k8s artifact set (the vip stage owns them). The
/// pinned package is resolved per node arch from the facts table.
pub fn runtime_tasks(
    cluster: &Cluster,
    facts: &kurin_core::facts::FactsTable,
    run: &Arc<RunContext>,
) -> Result<Vec<(Stage, Arc<dyn Task>)>> {
    let manifest = kurin_artifact::artifact::install_manifest(&run.sources)
        .map_err(|e| miette::miette!("load artifact manifest: {e}"))?;
    // The drop-in pins the sandbox image this manifest names.
    let pause = pause_image_from_manifest(&manifest);

    let mut out: Vec<(Stage, Arc<dyn Task>)> = Vec::new();
    for node in cluster.nodes.iter().filter(|n| n.role != NodeRole::Lb) {
        let spec = manifest
            .spec("crio", facts.arch(&node.name)?)
            .map_err(|e| miette::miette!("crio artifact entry: {e}"))?;
        out.push((
            Stage::Prepare,
            Arc::new(CrioInstall::new(node, spec.clone(), manifest.clone(), run)),
        ));
        out.push((Stage::Prepare, Arc::new(CrioConfig::new(node, &pause))));
        out.push((Stage::Prepare, Arc::new(CrioUnit::new(node, &spec.version))));
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// Prepare: static package -> /usr/local
// ---------------------------------------------------------------------------

/// Fetches the pinned CRI-O static package and installs it on the node.
/// Online the payload comes from the verified local cache; offline it is
/// read (and checksum-verified) out of the bundle directory.
pub struct CrioInstall {
    node: Node,
    spec: ArtifactSpec,
    /// Manifest the offline bundle is validated against (same underlay as
    /// `ArtifactsInstall`).
    manifest: ArtifactManifest,
    /// Run sources: offline dir and mirror zone.
    run: Arc<RunContext>,
}

impl CrioInstall {
    pub fn new(
        node: &Node,
        spec: ArtifactSpec,
        manifest: ArtifactManifest,
        run: &Arc<RunContext>,
    ) -> Self {
        Self {
            node: node.clone(),
            spec,
            manifest,
            run: Arc::clone(run),
        }
    }

    /// Resolve the local payload, online (verified cache) or offline
    /// (verified bundle directory).
    async fn payload(&self) -> miette::Result<PathBuf> {
        match &self.run.sources.offline_dir {
            Some(dir) => {
                let dm = ArtifactManifest::from_dir_with(dir, &self.manifest)
                    .map_err(|e| miette::miette!("read offline bundle {}: {e}", dir.display()))?;
                let found = dm.find(&self.spec.name, self.spec.arch).ok_or_else(|| {
                    miette::miette!(
                        "offline bundle {} lacks {} ({})",
                        dir.display(),
                        self.spec.name,
                        self.spec.arch
                    )
                })?;
                Ok(found.file.clone())
            }
            None => {
                let store = ArtifactStore::open_default()
                    .map_err(|e| miette::miette!("open artifact cache: {e}"))?;
                store
                    .fetch(&self.spec, self.run.sources.zone)
                    .await
                    .map_err(|e| miette::miette!("fetch {}: {e}", self.spec.name))
            }
        }
    }

    async fn probe(&self, session: &dyn Session) -> miette::Result<bool> {
        let out = session.exec("/usr/local/bin/crio -v").await?;
        Ok(out.ok()
            && out
                .stdout
                .contains(&format!("crio version {}", self.spec.version)))
    }
}

#[async_trait::async_trait]
impl Task for CrioInstall {
    fn id(&self) -> String {
        format!("prepare/crio-install@{}", self.node.name)
    }
    fn stage(&self) -> Stage {
        Stage::Prepare
    }
    fn node(&self) -> &str {
        &self.node.name
    }
    fn describe(&self) -> String {
        format!("install crio {} static package", self.spec.version)
    }

    async fn check(&self, session: &dyn Session) -> Result<Drift> {
        if self.probe(session).await? {
            Ok(Drift::InSync)
        } else {
            Ok(Drift::Drifted(format!(
                "/usr/local/bin/crio missing or not {}",
                self.spec.version
            )))
        }
    }

    async fn apply(&self, session: &dyn Session) -> miette::Result<Outcome> {
        let local = self.payload().await?;
        let bytes = std::fs::read(&local)
            .map_err(|e| miette::miette!("read cached crio package {}: {e}", local.display()))?;
        session.write_file(REMOTE_TARBALL, &bytes).await?;
        let out = session.exec(INSTALL_SCRIPT).await?;
        if !out.ok() {
            return Err(miette::miette!(
                "crio install failed on {} ({}): {}",
                self.node.name,
                out.exit_code,
                out.stderr.lines().last().unwrap_or("").trim()
            ));
        }
        if self.probe(session).await? {
            Ok(Outcome::Verified)
        } else {
            Err(miette::miette!(
                "/usr/local/bin/crio on {} does not report version {}",
                self.node.name,
                self.spec.version
            ))
        }
    }
}

// ---------------------------------------------------------------------------
// Prepare: /etc/crio/crio.conf.d/10-kurin.conf
// ---------------------------------------------------------------------------

/// Renders and ships kurin's CRI-O drop-in. Restarts crio only when it is
/// already running: a not-yet-started daemon picks the config up on
/// [`CrioUnit`]'s `enable --now`, and a concurrent restart race is harmless.
pub struct CrioConfig {
    node: Node,
    rendered: String,
}

impl CrioConfig {
    pub fn new(node: &Node, pause_image: &str) -> Self {
        let rendered = templates::render(
            "crio/10-kurin.conf.j2",
            minijinja::context! { pause_image => pause_image },
        )
        .expect("embedded crio config template renders");
        Self {
            node: node.clone(),
            rendered,
        }
    }

    pub fn rendered(&self) -> &str {
        &self.rendered
    }
}

#[async_trait::async_trait]
impl Task for CrioConfig {
    fn id(&self) -> String {
        format!("prepare/crio-config@{}", self.node.name)
    }
    fn stage(&self) -> Stage {
        Stage::Prepare
    }
    fn node(&self) -> &str {
        &self.node.name
    }
    fn describe(&self) -> String {
        format!("render + install {CRIO_DROPIN}")
    }

    async fn check(&self, session: &dyn Session) -> Result<Drift> {
        let want = sha256_hex(self.rendered.as_bytes());
        match session.file_sha256(CRIO_DROPIN).await? {
            Some(have) if have == want => Ok(Drift::InSync),
            _ => Ok(Drift::Drifted(format!(
                "{CRIO_DROPIN} differs from rendered config"
            ))),
        }
    }

    async fn apply(&self, session: &dyn Session) -> miette::Result<Outcome> {
        let dir = Path::new(CRIO_DROPIN).parent().expect("drop-in has parent");
        session.exec(&format!("mkdir -p {}", dir.display())).await?;
        session
            .write_file(CRIO_DROPIN, self.rendered.as_bytes())
            .await?;
        let out = session
            .exec(
                "if systemctl is-active --quiet crio.service; then \
                 systemctl restart crio.service; fi",
            )
            .await?;
        if !out.ok() {
            return Err(miette::miette!(
                "crio restart after config change failed on {}: {}",
                self.node.name,
                out.stderr.trim()
            ));
        }
        Ok(Outcome::Verified)
    }
}

// ---------------------------------------------------------------------------
// Prepare: systemd unit
// ---------------------------------------------------------------------------

/// Renders, ships and enables (--now) the crio systemd unit. The binaries
/// are delivered by [`CrioInstall`]; this task owns the unit and activation.
pub struct CrioUnit {
    node: Node,
    rendered: String,
}

impl CrioUnit {
    pub fn new(node: &Node, crio_version: &str) -> Self {
        let rendered = templates::render(
            "crio/crio.service.j2",
            minijinja::context! { crio_version => crio_version },
        )
        .expect("embedded crio unit template renders");
        Self {
            node: node.clone(),
            rendered,
        }
    }
}

#[async_trait::async_trait]
impl Task for CrioUnit {
    fn id(&self) -> String {
        format!("prepare/crio-unit@{}", self.node.name)
    }
    fn stage(&self) -> Stage {
        Stage::Prepare
    }
    fn node(&self) -> &str {
        &self.node.name
    }
    fn describe(&self) -> String {
        format!("render + install {CRIO_UNIT}, enable --now")
    }

    async fn check(&self, session: &dyn Session) -> Result<Drift> {
        let want = sha256_hex(self.rendered.as_bytes());
        if session.file_sha256(CRIO_UNIT).await? != Some(want) {
            return Ok(Drift::Drifted(
                "crio.service unit differs from rendered".into(),
            ));
        }
        if !session.service_active("crio").await? {
            return Ok(Drift::Drifted("crio.service not active".into()));
        }
        Ok(Drift::InSync)
    }

    async fn apply(&self, session: &dyn Session) -> miette::Result<Outcome> {
        session
            .write_file(CRIO_UNIT, self.rendered.as_bytes())
            .await?;
        // Sibling tasks (binary install, config drop-in) run in the same
        // parallel stage: wait for their on-disk markers before starting,
        // otherwise crio exits on missing binaries and systemd parks the
        // unit in a failed state we would have to reset-failed.
        let out = session
            .exec(
                "for i in $(seq 1 120); do \
                   [ -x /usr/local/bin/crio ] && [ -x /usr/local/libexec/crio/crun ] \
                     && [ -f /etc/crio/crio.conf.d/10-kurin.conf ] && break; \
                   sleep 2; \
                 done; \
                 systemctl daemon-reload && systemctl reset-failed crio.service 2>/dev/null || true; \
                 systemctl enable --now crio.service && systemctl is-active crio.service",
            )
            .await?;
        if out.ok() {
            Ok(Outcome::Verified)
        } else {
            Err(miette::miette!(
                "crio unit install failed on {}: {}",
                self.node.name,
                out.stderr.trim()
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn crio_cluster() -> Cluster {
        let toml = r#"version = "v1alpha1"
name = "crio"
[kubernetes]
version = "1.33.1"
runtime = "crio"
[network]
pod-cidr = "10.233.64.0/18"
service-cidr = "10.233.0.0/18"
[ssh]
user = "root"
[ssh.auth]
method = "password"
password = "fake"
[nodes.cp1]
address = "10.99.0.11"
role = "control-plane"
"#;
        kurin_config::parse_str(std::path::Path::new("crio.toml"), toml).expect("cluster parses")
    }

    #[tokio::test]
    async fn crio_dropin_renders_the_manifests_pause_image() {
        // The sandbox image comes from the run's manifest: a re-pinned
        // pause (a newer Kubernetes release) must reach 10-kurin.conf.
        let cluster = crio_cluster();
        for (sources, expected, stale) in [
            (
                kurin_core::run::ArtifactSources::embedded(),
                kurin_artifact::version::PAUSE_IMAGE,
                "registry.k8s.io/pause:3.11.0",
            ),
            (
                crate::test_util::pause_pinned_sources("3.11.0"),
                "registry.k8s.io/pause:3.11.0",
                kurin_artifact::version::PAUSE_IMAGE,
            ),
        ] {
            let facts =
                kurin_core::facts::FactsTable::synthetic(&cluster).expect("synthetic facts");
            let run = Arc::new(
                RunContext::new("test-op", &cluster.name, sources).with_facts(facts.clone()),
            );
            let tasks = runtime_tasks(&cluster, &facts, &run).expect("crio tasks");
            let config = tasks
                .iter()
                .find(|(_, t)| t.id() == "prepare/crio-config@cp1")
                .expect("crio config task")
                .1
                .clone();
            let rendered = crate::test_util::applied_file(&*config, CRIO_DROPIN).await;
            assert!(rendered.contains(expected), "want {expected}: {rendered}");
            assert!(!rendered.contains(stale), "stale {stale}: {rendered}");
        }
    }
}
