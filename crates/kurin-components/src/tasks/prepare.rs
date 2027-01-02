//! prepare/*: makes changes (sysctl, modules, containerd config/service).
//! Each task's `check` compares the desired state to the node probe.

use kurin_config::Node;
use miette::Result;

use crate::templates;
use kurin_core::engine::{Drift, Outcome, Session, Stage, Task};

pub struct Sysctl {
    node: Node,
    cis: bool,
}

pub const KERNEL_MODULES: &[&str] = &["overlay", "br_netfilter", "nf_conntrack"];
const MODULES_LOAD_PATH: &str = "/etc/modules-load.d/kurin.conf";

pub const K8S_SYSCTL: &[(&str, &str)] = &[
    ("net.bridge.bridge-nf-call-iptables", "1"),
    ("net.bridge.bridge-nf-call-ip6tables", "1"),
    ("net.ipv4.ip_forward", "1"),
];

/// Kernel defaults `protectKernelDefaults: true` requires (CIS 4.2.x).
pub const CIS_SYSCTL: &[(&str, &str)] = &[
    ("vm.overcommit_memory", "1"),
    ("kernel.panic", "10"),
    ("kernel.panic_on_oops", "1"),
];

impl Sysctl {
    pub fn new(node: &Node, cis: bool) -> Self {
        Self {
            node: node.clone(),
            cis,
        }
    }

    /// The persisted/checked key set for this cluster's profile.
    fn pairs(&self) -> Vec<(&'static str, &'static str)> {
        let mut pairs = K8S_SYSCTL.to_vec();
        if self.cis {
            pairs.extend_from_slice(CIS_SYSCTL);
        }
        pairs
    }
}

#[async_trait::async_trait]
impl Task for Sysctl {
    fn id(&self) -> String {
        format!("prepare/sysctl@{}", self.node.name)
    }
    fn stage(&self) -> Stage {
        Stage::Prepare
    }
    fn node(&self) -> &str {
        &self.node.name
    }
    fn describe(&self) -> String {
        format!("modprobe overlay br_netfilter nf_conntrack; persist {}", {
            let keys: Vec<_> = self.pairs().iter().map(|(k, _)| *k).collect();
            keys.join(" ")
        })
    }

    async fn check(&self, session: &dyn Session) -> Result<Drift> {
        let mut drift = None;
        for (key, want) in self.pairs() {
            let out = session.exec(&format!("sysctl -n {key}")).await?;
            if out.stdout.trim() != want {
                drift = Some(format!("{key} = {} (want {want})", out.stdout.trim()));
                break;
            }
        }
        // Persisted configuration must match too, or a reboot regresses.
        let out = session
            .exec("cat /etc/sysctl.d/99-kurin.conf 2>/dev/null || true")
            .await?;
        let expected = sysctl_unit(&self.pairs());
        if out.stdout.trim() != expected.trim() {
            drift = drift.or_else(|| Some("/etc/sysctl.d/99-kurin.conf out of date".into()));
        }
        if drift.is_none() {
            let out = session
                .exec(&format!("cat {MODULES_LOAD_PATH} 2>/dev/null || true"))
                .await?;
            let expected = modules_load_unit();
            if out.stdout.trim() != expected.trim() {
                drift = Some(format!("{MODULES_LOAD_PATH} out of date"));
            }
        }
        if drift.is_none() {
            let probe = KERNEL_MODULES
                .iter()
                .map(|m| {
                    format!(
                        "if [ ! -d /sys/module/{m} ] && ! grep -q '^{m} ' /proc/modules 2>/dev/null; then echo {m}; fi"
                    )
                })
                .collect::<Vec<_>>()
                .join("; ");
            let out = session.exec(&probe).await?;
            let missing: Vec<&str> = out.stdout.split_whitespace().collect();
            if !missing.is_empty() {
                drift = Some(format!(
                    "kernel module(s) not loaded: {}",
                    missing.join(", ")
                ));
            }
        }
        Ok(match drift {
            Some(reason) => Drift::Drifted(reason),
            None => Drift::InSync,
        })
    }

    async fn apply(&self, session: &dyn Session) -> miette::Result<Outcome> {
        let mut script = String::from("set -e\n");
        // Persist the module list before writing into its directory, and
        // load the bridge/conntrack modules kube-proxy and bridge sysctls
        // depend on.
        script.push_str("mkdir -p /etc/modules-load.d\n");
        script.push_str(&format!(
            "printf '{}' > {MODULES_LOAD_PATH}\n",
            KERNEL_MODULES
                .iter()
                .map(|m| format!("{m}\\n"))
                .collect::<String>()
        ));
        script.push_str("modprobe overlay 2>&1 || true\n");
        script.push_str("modprobe bridge 2>&1 || true\n");
        script.push_str("modprobe br_netfilter 2>&1 || true\n");
        script.push_str("modprobe nf_conntrack 2>&1 || true\n");
        script.push_str(&format!(
            "cat > /etc/sysctl.d/99-kurin.conf <<'EOF'\n{}EOF\n",
            sysctl_unit(&self.pairs())
        ));
        // `sysctl --system` first (it may abort on a missing bridge key);
        // then re-assert every key explicitly, last, so a distro drop-in
        // cannot leave ip_forward at 0.
        script.push_str("sysctl --system >/dev/null 2>&1 || true\n");
        for (key, value) in self.pairs() {
            script.push_str(&format!("sysctl -w {key}={value} 2>&1 || true\n"));
        }
        let out = session.exec(&script).await?;
        if out.ok() {
            Ok(Outcome::Verified)
        } else {
            Err(miette::miette!(
                "sysctl apply failed on {} (exit {}): {}",
                self.node.name,
                out.exit_code,
                out.stderr.trim()
            ))
        }
    }
}

fn sysctl_unit(pairs: &[(&str, &str)]) -> String {
    pairs.iter().map(|(k, v)| format!("{k} = {v}\n")).collect()
}

fn modules_load_unit() -> String {
    KERNEL_MODULES.iter().map(|m| format!("{m}\n")).collect()
}

pub const CRICTL_CONFIG_PATH: &str = "/etc/crictl.yaml";
const CRICTL_CONFIG: &str = "\
runtime-endpoint: unix:///run/containerd/containerd.sock
image-endpoint: unix:///run/containerd/containerd.sock
timeout: 10
debug: false
";

pub struct ContainerdConfig {
    node: Node,
    pause_image: String,
}

impl ContainerdConfig {
    pub fn new(node: &Node, pause_image: &str) -> Self {
        Self {
            node: node.clone(),
            pause_image: pause_image.to_string(),
        }
    }

    fn rendered(&self) -> String {
        templates::render(
            "containerd/config.toml.j2",
            minijinja::context! { pause_image => self.pause_image },
        )
        .expect("embedded containerd template renders")
    }
}

#[async_trait::async_trait]
impl Task for ContainerdConfig {
    fn id(&self) -> String {
        format!("prepare/containerd-config@{}", self.node.name)
    }
    fn stage(&self) -> Stage {
        Stage::Prepare
    }
    fn node(&self) -> &str {
        &self.node.name
    }
    fn describe(&self) -> String {
        "render + install /etc/containerd/config.toml and /etc/crictl.yaml".into()
    }

    async fn check(&self, session: &dyn Session) -> Result<Drift> {
        let want = sha256_hex(self.rendered().as_bytes());
        if session.file_sha256("/etc/containerd/config.toml").await? != Some(want) {
            return Ok(Drift::Drifted(
                "/etc/containerd/config.toml differs from rendered config".into(),
            ));
        }
        let want_crictl = sha256_hex(CRICTL_CONFIG.as_bytes());
        if session.file_sha256(CRICTL_CONFIG_PATH).await? != Some(want_crictl) {
            return Ok(Drift::Drifted(format!(
                "{CRICTL_CONFIG_PATH} differs from rendered config"
            )));
        }
        Ok(Drift::InSync)
    }

    async fn apply(&self, session: &dyn Session) -> miette::Result<Outcome> {
        session
            .write_file("/etc/containerd/config.toml", self.rendered().as_bytes())
            .await?;
        session
            .write_file(CRICTL_CONFIG_PATH, CRICTL_CONFIG.as_bytes())
            .await?;
        let out = session
            .exec("systemctl restart containerd && systemctl is-active containerd")
            .await?;
        if out.ok() {
            Ok(Outcome::Verified)
        } else {
            Err(miette::miette!(
                "containerd restart failed on {}: {}",
                self.node.name,
                out.stderr.trim()
            ))
        }
    }
}

const CONTAINERD_UNIT_PATH: &str = "/etc/systemd/system/containerd.service";
const KUBELET_UNIT_PATH: &str = "/etc/systemd/system/kubelet.service";

/// Renders, ships and enables the containerd systemd unit. The binary is
/// delivered by the artifact model; this task owns the unit file and its
/// service activation.
pub struct ContainerdUnit {
    node: Node,
    rendered: String,
}

impl ContainerdUnit {
    pub fn new(node: &Node) -> Self {
        let rendered = templates::render(
            "systemd/containerd.service.j2",
            minijinja::context! {
                containerd_version => kurin_artifact::version::CONTAINERD_VERSION,
            },
        )
        .expect("embedded containerd unit template renders");
        Self {
            node: node.clone(),
            rendered,
        }
    }
}

#[async_trait::async_trait]
impl Task for ContainerdUnit {
    fn id(&self) -> String {
        format!("prepare/containerd-unit@{}", self.node.name)
    }
    fn stage(&self) -> Stage {
        Stage::Prepare
    }
    fn node(&self) -> &str {
        &self.node.name
    }
    fn describe(&self) -> String {
        format!("render + install {CONTAINERD_UNIT_PATH}, enable --now")
    }

    async fn check(&self, session: &dyn Session) -> Result<Drift> {
        let want = sha256_hex(self.rendered.as_bytes());
        if session.file_sha256(CONTAINERD_UNIT_PATH).await? != Some(want) {
            return Ok(Drift::Drifted(
                "containerd.service unit differs from rendered".into(),
            ));
        }
        if !session.service_active("containerd").await? {
            return Ok(Drift::Drifted("containerd.service not active".into()));
        }
        Ok(Drift::InSync)
    }

    async fn apply(&self, session: &dyn Session) -> miette::Result<Outcome> {
        session
            .write_file(CONTAINERD_UNIT_PATH, self.rendered.as_bytes())
            .await?;
        let out = session
            .exec("systemctl daemon-reload && systemctl enable --now containerd.service")
            .await?;
        if out.ok() {
            Ok(Outcome::Verified)
        } else {
            Err(miette::miette!(
                "containerd unit install failed on {}: {}",
                self.node.name,
                out.stderr.trim()
            ))
        }
    }
}

/// Renders, ships and enables the kubelet systemd unit. Kubelet is enabled
/// but NOT started here: kubeadm's kubelet-start phase is the activation
/// point once kubeconfig exists.
pub struct KubeletUnit {
    node: Node,
    rendered: String,
}

impl KubeletUnit {
    pub fn new(node: &Node, pause_image: &str, kubernetes_version: &str) -> Self {
        let rendered = templates::render(
            "systemd/kubelet.service.j2",
            minijinja::context! {
                pause_image => pause_image,
                kubernetes_version => kubernetes_version.to_string(),
            },
        )
        .expect("embedded kubelet unit template renders");
        Self {
            node: node.clone(),
            rendered,
        }
    }
}

#[async_trait::async_trait]
impl Task for KubeletUnit {
    fn id(&self) -> String {
        format!("prepare/kubelet-unit@{}", self.node.name)
    }
    fn stage(&self) -> Stage {
        Stage::Prepare
    }
    fn node(&self) -> &str {
        &self.node.name
    }
    fn describe(&self) -> String {
        format!("render + install {KUBELET_UNIT_PATH}, enable (start deferred to kubeadm)")
    }

    async fn check(&self, session: &dyn Session) -> Result<Drift> {
        let want = sha256_hex(self.rendered.as_bytes());
        if session.file_sha256(KUBELET_UNIT_PATH).await? != Some(want) {
            return Ok(Drift::Drifted(
                "kubelet.service unit differs from rendered".into(),
            ));
        }
        let out = session.exec("systemctl is-enabled kubelet.service").await?;
        if !out.ok() {
            return Ok(Drift::Drifted("kubelet.service not enabled".into()));
        }
        Ok(Drift::InSync)
    }

    async fn apply(&self, session: &dyn Session) -> miette::Result<Outcome> {
        session
            .write_file(KUBELET_UNIT_PATH, self.rendered.as_bytes())
            .await?;
        let out = session
            .exec("systemctl daemon-reload && systemctl enable kubelet.service")
            .await?;
        if out.ok() {
            Ok(Outcome::Verified)
        } else {
            Err(miette::miette!(
                "kubelet unit install failed on {}: {}",
                self.node.name,
                out.stderr.trim()
            ))
        }
    }
}

pub(crate) fn sha256_hex(data: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    let mut h = Sha256::new();
    h.update(data);
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use kurin_config::ResolvedSsh;

    use std::collections::BTreeMap;

    fn node(name: &str) -> Node {
        Node {
            name: name.into(),
            role: kurin_config::NodeRole::ControlPlane,
            address: "192.168.10.11".parse().unwrap(),
            internal_address: "192.168.10.11".parse().unwrap(),
            ssh: ResolvedSsh {
                user: "root".into(),
                port: 22,
                r#become: kurin_config::BecomeMode::Auto,
                become_password: None,
                known_hosts: Default::default(),
                auth: kurin_config::SshAuth::Password {
                    password: "x".into(),
                },
            },
            labels: BTreeMap::new(),
            arch: None,
        }
    }

    #[test]
    fn containerd_unit_has_xurl_restart_and_environment() {
        let unit = ContainerdUnit::new(&node("m1")).rendered;
        assert!(
            unit.contains("X-URL="),
            "unit documents artifact source: {unit}"
        );
        assert!(unit.contains(kurin_artifact::version::CONTAINERD_VERSION));
        assert!(unit.contains("Restart=always"));
        assert!(unit.contains("Environment="));
        assert!(unit.contains("ExecStart=/usr/local/bin/containerd"));
    }

    #[test]
    fn kubelet_unit_uses_pause_image_and_restarts() {
        let unit = KubeletUnit::new(
            &node("m1"),
            kurin_artifact::version::PAUSE_IMAGE,
            kurin_artifact::version::KUBERNETES_VERSION,
        )
        .rendered;
        assert!(
            unit.contains(kurin_artifact::version::PAUSE_IMAGE),
            "pause image rendered: {unit}"
        );
        assert!(unit.contains("Restart=always"));
        assert!(unit.contains("EnvironmentFile=-/var/lib/kubelet/kubeadm-flags.env"));
        assert!(unit.contains(kurin_artifact::version::KUBERNETES_VERSION));
    }

    #[test]
    fn cis_sysctl_adds_the_kernel_defaults() {
        let default = Sysctl::new(&node("m1"), false);
        assert_eq!(default.pairs(), K8S_SYSCTL.to_vec());
        let cis = Sysctl::new(&node("m1"), true);
        for (key, value) in CIS_SYSCTL {
            assert!(
                cis.pairs().contains(&(*key, *value)),
                "cis sysctl missing {key}={value}"
            );
        }
    }

    #[test]
    fn containerd_config_toml_uses_pause_image() {
        let cfg =
            ContainerdConfig::new(&node("m1"), kurin_artifact::version::PAUSE_IMAGE).rendered();
        assert!(cfg.contains(kurin_artifact::version::PAUSE_IMAGE));
        assert!(cfg.contains("SystemdCgroup = true"));
    }

    struct MockSession {
        files: std::sync::Mutex<std::collections::HashMap<String, Vec<u8>>>,
        commands: std::sync::Mutex<Vec<String>>,
        missing_modules: std::sync::Mutex<String>,
    }

    impl MockSession {
        fn new() -> Self {
            Self {
                files: std::sync::Mutex::new(std::collections::HashMap::new()),
                commands: std::sync::Mutex::new(Vec::new()),
                missing_modules: std::sync::Mutex::new(String::new()),
            }
        }
    }

    #[async_trait::async_trait]
    impl Session for MockSession {
        async fn exec(&self, command: &str) -> Result<kurin_core::engine::ExecOutput> {
            self.commands.lock().unwrap().push(command.to_string());
            let stdout = if let Some(key) = command.strip_prefix("sysctl -n ") {
                K8S_SYSCTL
                    .iter()
                    .find(|(k, _)| *k == key)
                    .map(|(_, v)| format!("{v}\n"))
                    .unwrap_or_default()
            } else if command.starts_with("cat /etc/sysctl.d/99-kurin.conf") {
                self.files
                    .lock()
                    .unwrap()
                    .get("/etc/sysctl.d/99-kurin.conf")
                    .map(|b| String::from_utf8_lossy(b).into_owned())
                    .unwrap_or_default()
            } else if command.starts_with("cat /etc/modules-load.d/kurin.conf") {
                self.files
                    .lock()
                    .unwrap()
                    .get(MODULES_LOAD_PATH)
                    .map(|b| String::from_utf8_lossy(b).into_owned())
                    .unwrap_or_default()
            } else if command.contains("/sys/module/") {
                self.missing_modules.lock().unwrap().clone()
            } else {
                String::new()
            };
            Ok(kurin_core::engine::ExecOutput {
                exit_code: 0,
                stdout,
                stderr: String::new(),
            })
        }

        async fn write_file(&self, path: &str, contents: &[u8]) -> Result<()> {
            self.files
                .lock()
                .unwrap()
                .insert(path.to_string(), contents.to_vec());
            Ok(())
        }

        async fn file_sha256(&self, path: &str) -> Result<Option<String>> {
            Ok(self
                .files
                .lock()
                .unwrap()
                .get(path)
                .map(|b| sha256_hex(b)))
        }

        async fn service_active(&self, _name: &str) -> Result<bool> {
            Ok(true)
        }
    }

    #[tokio::test]
    async fn sysctl_persists_and_loads_nf_conntrack() {
        let task = Sysctl::new(&node("m1"), false);
        assert!(task.describe().contains("nf_conntrack"));

        let s = MockSession::new();
        assert!(matches!(task.apply(&s).await.unwrap(), Outcome::Verified));
        let script = s.commands.lock().unwrap().join("\n");
        assert!(
            script.contains("printf 'overlay\\nbr_netfilter\\nnf_conntrack\\n' > /etc/modules-load.d/kurin.conf"),
            "{script}"
        );
        assert!(
            script.contains("modprobe nf_conntrack 2>&1 || true"),
            "{script}"
        );
    }

    #[tokio::test]
    async fn sysctl_check_detects_missing_nf_conntrack_persistence_and_load() {
        let task = Sysctl::new(&node("m1"), false);
        let s = MockSession::new();
        s.files.lock().unwrap().insert(
            "/etc/sysctl.d/99-kurin.conf".into(),
            sysctl_unit(K8S_SYSCTL).into_bytes(),
        );
        // Old kurin.conf without nf_conntrack -> Drifted.
        s.files.lock().unwrap().insert(
            MODULES_LOAD_PATH.into(),
            b"overlay\nbr_netfilter\n".to_vec(),
        );
        assert!(matches!(
            task.check(&s).await.unwrap(),
            Drift::Drifted(ref msg) if msg.contains(MODULES_LOAD_PATH)
        ));

        // Persisted, but nf_conntrack not loaded at runtime -> Drifted.
        s.files
            .lock()
            .unwrap()
            .insert(MODULES_LOAD_PATH.into(), modules_load_unit().into_bytes());
        *s.missing_modules.lock().unwrap() = "nf_conntrack\n".into();
        assert!(matches!(
            task.check(&s).await.unwrap(),
            Drift::Drifted(ref msg) if msg.contains("nf_conntrack")
        ));

        // Persisted and loaded -> InSync.
        s.missing_modules.lock().unwrap().clear();
        assert!(matches!(task.check(&s).await.unwrap(), Drift::InSync));
    }

    #[tokio::test]
    async fn containerd_config_installs_and_checks_crictl_yaml() {
        let task = ContainerdConfig::new(&node("m1"), kurin_artifact::version::PAUSE_IMAGE);
        let s = MockSession::new();
        // Only config.toml present -> Drifted due to missing /etc/crictl.yaml.
        s.files.lock().unwrap().insert(
            "/etc/containerd/config.toml".into(),
            task.rendered().into_bytes(),
        );
        assert!(matches!(
            task.check(&s).await.unwrap(),
            Drift::Drifted(ref msg) if msg.contains(CRICTL_CONFIG_PATH)
        ));

        // apply writes /etc/crictl.yaml pointing to containerd socket.
        assert!(matches!(task.apply(&s).await.unwrap(), Outcome::Verified));
        let crictl = String::from_utf8(
            s.files
                .lock()
                .unwrap()
                .get(CRICTL_CONFIG_PATH)
                .cloned()
                .expect("/etc/crictl.yaml written"),
        )
        .unwrap();
        assert!(crictl.contains("runtime-endpoint: unix:///run/containerd/containerd.sock"));
        assert!(crictl.contains("image-endpoint: unix:///run/containerd/containerd.sock"));
        assert!(crictl.contains("timeout: 10"));

        // Both present and matching -> InSync.
        assert!(matches!(task.check(&s).await.unwrap(), Drift::InSync));
    }
}
