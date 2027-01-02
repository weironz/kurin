use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicUsize, Ordering};

use kurin_api::{CapabilityRow, CatalogAddon, PackageView};
use serde_json::{Map, Value};

pub const DEFAULT_POD_CIDR: &str = "10.233.64.0/18";
pub const DEFAULT_SERVICE_CIDR: &str = "10.233.0.0/18";
pub const DEFAULT_DNS_DOMAIN: &str = "cluster.local";

/// The 9 steps of the cluster creation wizard (0-indexed).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WizardStep {
    Template,
    Basic,
    Nodes,
    Auth,
    Network,
    Components,
    Offline,
    Review,
    Confirm,
}

pub const STEPS: [WizardStep; 9] = [
    WizardStep::Template,
    WizardStep::Basic,
    WizardStep::Nodes,
    WizardStep::Auth,
    WizardStep::Network,
    WizardStep::Components,
    WizardStep::Offline,
    WizardStep::Review,
    WizardStep::Confirm,
];

impl WizardStep {
    pub const fn as_str(self) -> &'static str {
        match self {
            WizardStep::Template => "template",
            WizardStep::Basic => "basic",
            WizardStep::Nodes => "nodes",
            WizardStep::Auth => "auth",
            WizardStep::Network => "network",
            WizardStep::Components => "components",
            WizardStep::Offline => "offline",
            WizardStep::Review => "review",
            WizardStep::Confirm => "confirm",
        }
    }

    pub const fn title_key(self) -> &'static str {
        match self {
            WizardStep::Template => "wizard.step.template",
            WizardStep::Basic => "wizard.step.basic",
            WizardStep::Nodes => "wizard.step.nodes",
            WizardStep::Auth => "wizard.step.auth",
            WizardStep::Network => "wizard.step.network",
            WizardStep::Components => "wizard.step.components",
            WizardStep::Offline => "wizard.step.offline",
            WizardStep::Review => "wizard.step.review",
            WizardStep::Confirm => "wizard.step.confirm",
        }
    }

    pub const fn index(self) -> usize {
        match self {
            WizardStep::Template => 0,
            WizardStep::Basic => 1,
            WizardStep::Nodes => 2,
            WizardStep::Auth => 3,
            WizardStep::Network => 4,
            WizardStep::Components => 5,
            WizardStep::Offline => 6,
            WizardStep::Review => 7,
            WizardStep::Confirm => 8,
        }
    }
}

/// Built-in cluster templates shown on Step 1.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TemplateId {
    Single,
    HaKubeVip,
    HaKurinLb,
    K3sEdge,
    Blank,
}

pub const TEMPLATES: [TemplateId; 5] = [
    TemplateId::Single,
    TemplateId::HaKubeVip,
    TemplateId::HaKurinLb,
    TemplateId::K3sEdge,
    TemplateId::Blank,
];

impl TemplateId {
    pub const fn as_str(self) -> &'static str {
        match self {
            TemplateId::Single => "single",
            TemplateId::HaKubeVip => "ha-kubevip",
            TemplateId::HaKurinLb => "ha-kurinlb",
            TemplateId::K3sEdge => "k3s-edge",
            TemplateId::Blank => "blank",
        }
    }

    pub const fn title_key(self) -> &'static str {
        match self {
            TemplateId::Single => "wizard.template.single.title",
            TemplateId::HaKubeVip => "wizard.template.haKubeVip.title",
            TemplateId::HaKurinLb => "wizard.template.haKurinLb.title",
            TemplateId::K3sEdge => "wizard.template.k3sEdge.title",
            TemplateId::Blank => "wizard.template.blank.title",
        }
    }

    pub const fn description_key(self) -> &'static str {
        match self {
            TemplateId::Single => "wizard.template.single.description",
            TemplateId::HaKubeVip => "wizard.template.haKubeVip.description",
            TemplateId::HaKurinLb => "wizard.template.haKurinLb.description",
            TemplateId::K3sEdge => "wizard.template.k3sEdge.description",
            TemplateId::Blank => "wizard.template.blank.description",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TemplateNodePlan {
    pub control_plane: usize,
    pub worker: usize,
    pub lb: usize,
    pub registry: usize,
}

pub const fn template_node_plan(id: TemplateId) -> TemplateNodePlan {
    match id {
        TemplateId::Single => TemplateNodePlan {
            control_plane: 1,
            worker: 0,
            lb: 0,
            registry: 0,
        },
        TemplateId::HaKubeVip => TemplateNodePlan {
            control_plane: 3,
            worker: 0,
            lb: 0,
            registry: 0,
        },
        TemplateId::HaKurinLb => TemplateNodePlan {
            control_plane: 3,
            worker: 0,
            lb: 1,
            registry: 0,
        },
        TemplateId::K3sEdge => TemplateNodePlan {
            control_plane: 1,
            worker: 2,
            lb: 0,
            registry: 0,
        },
        TemplateId::Blank => TemplateNodePlan {
            control_plane: 0,
            worker: 0,
            lb: 0,
            registry: 0,
        },
    }
}

/// Apply a template's defaults onto `form` without discarding unrelated user edits.
pub fn apply_template(form: &mut WizardForm, template: TemplateId) {
    match template {
        TemplateId::Single => {
            form.distribution = "kubeadm".to_string();
            form.runtime = "containerd".to_string();
            form.cni = "calico".to_string();
            form.ha_mode = "none".to_string();
        }
        TemplateId::HaKubeVip => {
            form.distribution = "kubeadm".to_string();
            form.runtime = "containerd".to_string();
            form.cni = "calico".to_string();
            form.ha_mode = "kube-vip".to_string();
            form.control_plane_count = 3;
            form.worker_count = 0;
        }
        TemplateId::HaKurinLb => {
            form.distribution = "kubeadm".to_string();
            form.runtime = "containerd".to_string();
            form.cni = "calico".to_string();
            form.ha_mode = "kurin-lb".to_string();
            form.control_plane_count = 3;
            form.lb_count = 1;
            form.worker_count = 0;
        }
        TemplateId::K3sEdge => {
            form.distribution = "k3s".to_string();
            form.runtime = "containerd".to_string();
            form.cni = "flannel".to_string();
            form.ha_mode = "kube-vip".to_string();
            form.control_plane_count = 1;
            form.worker_count = 2;
        }
        TemplateId::Blank => {}
    }
    form.template = Some(template);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NodeRoleForm {
    ControlPlane,
    Worker,
    Lb,
    Registry,
}

impl NodeRoleForm {
    pub const fn as_str(self) -> &'static str {
        match self {
            NodeRoleForm::ControlPlane => "control-plane",
            NodeRoleForm::Worker => "worker",
            NodeRoleForm::Lb => "lb",
            NodeRoleForm::Registry => "registry",
        }
    }

    pub const fn label_key(self) -> &'static str {
        match self {
            NodeRoleForm::ControlPlane => "wizard.nodes.role.control-plane",
            NodeRoleForm::Worker => "wizard.nodes.role.worker",
            NodeRoleForm::Lb => "wizard.nodes.role.lb",
            NodeRoleForm::Registry => "wizard.nodes.role.registry",
        }
    }

    pub fn from_value(s: &str) -> Self {
        match s {
            "control-plane" => NodeRoleForm::ControlPlane,
            "lb" => NodeRoleForm::Lb,
            "registry" => NodeRoleForm::Registry,
            _ => NodeRoleForm::Worker,
        }
    }
}

pub const NODE_ROLES: [NodeRoleForm; 4] = [
    NodeRoleForm::ControlPlane,
    NodeRoleForm::Worker,
    NodeRoleForm::Lb,
    NodeRoleForm::Registry,
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProbeState {
    Probing,
    Ok {
        arch: String,
        os: String,
        os_version: String,
        cpus: u32,
        mem_mib: u64,
        disk_root_mib: u64,
        sudo: String,
        is_root: bool,
    },
    Failed {
        error: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NodeRow {
    pub key: String,
    pub name: String,
    pub address: String,
    pub internal_address: String,
    pub role: NodeRoleForm,
    pub user: String,
    pub port: String,
    pub labels: String,
    pub probe: Option<ProbeState>,
}

static ROW_SEQ: AtomicUsize = AtomicUsize::new(0);

pub fn next_node_key() -> String {
    let id = ROW_SEQ.fetch_add(1, Ordering::Relaxed) + 1;
    format!("node-{id}")
}

pub fn build_node_row(name: &str, address: &str, role: NodeRoleForm) -> NodeRow {
    NodeRow {
        key: next_node_key(),
        name: name.to_string(),
        address: address.to_string(),
        internal_address: String::new(),
        role,
        user: String::new(),
        port: String::new(),
        labels: String::new(),
        probe: None,
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct AddonSelection {
    pub name: String,
    pub values: Value,
}

impl AddonSelection {
    pub fn empty(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            values: Value::Object(Map::new()),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct WizardForm {
    pub template: Option<TemplateId>,
    pub name: String,
    pub distribution: String,
    pub kubernetes_version: String,
    pub runtime: String,
    pub zone: String,
    pub control_plane_count: usize,
    pub worker_count: usize,
    pub lb_count: usize,
    pub nodes: Vec<NodeRow>,
    pub ssh_user: String,
    pub ssh_port: String,
    pub auth_method: String,
    pub password_env: String,
    pub password_file: String,
    pub key_path: String,
    pub key_passphrase_env: String,
    pub r#become: bool,
    pub become_password_env: String,
    pub known_hosts: String,
    pub pod_cidr: String,
    pub service_cidr: String,
    pub dns_domain: String,
    pub cni: String,
    pub ha_mode: String,
    pub vip: String,
    pub registry_choice: String,
    pub external_registry_address: String,
    pub addons: BTreeMap<String, AddonSelection>,
    pub package_mode: String,
    pub package_id: Option<String>,
    pub package_uri: String,
    pub toml_mode: bool,
}

pub fn empty_form() -> WizardForm {
    WizardForm {
        template: None,
        name: String::new(),
        distribution: "kubeadm".to_string(),
        kubernetes_version: String::new(),
        runtime: "containerd".to_string(),
        zone: "global".to_string(),
        control_plane_count: 0,
        worker_count: 0,
        lb_count: 0,
        nodes: Vec::new(),
        ssh_user: "root".to_string(),
        ssh_port: "22".to_string(),
        auth_method: "key".to_string(),
        password_env: String::new(),
        password_file: String::new(),
        key_path: String::new(),
        key_passphrase_env: String::new(),
        r#become: false,
        become_password_env: String::new(),
        known_hosts: "tofu".to_string(),
        pod_cidr: DEFAULT_POD_CIDR.to_string(),
        service_cidr: DEFAULT_SERVICE_CIDR.to_string(),
        dns_domain: DEFAULT_DNS_DOMAIN.to_string(),
        cni: String::new(),
        ha_mode: "none".to_string(),
        vip: String::new(),
        registry_choice: "none".to_string(),
        external_registry_address: String::new(),
        addons: BTreeMap::new(),
        package_mode: "online".to_string(),
        package_id: None,
        package_uri: String::new(),
        toml_mode: false,
    }
}

/// Match DNS-1123 subdomain style: `^[a-z0-9]([-a-z0-9.]*[a-z0-9])?$`.
pub fn is_valid_cluster_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    if bytes.is_empty() {
        return false;
    }
    let is_alnum = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit();
    if !is_alnum(bytes[0]) || !is_alnum(bytes[bytes.len() - 1]) {
        return false;
    }
    bytes.iter().all(|&b| is_alnum(b) || b == b'-' || b == b'.')
}

/// Local forward-navigation gate for each step (server validation handles semantic rules).
pub fn step_blocked(step: WizardStep, form: &WizardForm) -> Option<&'static str> {
    match step {
        WizardStep::Template => form.template.is_none().then_some("wizard.blocked.template"),
        WizardStep::Basic => {
            if !is_valid_cluster_name(&form.name) {
                return Some("wizard.blocked.name");
            }
            if form.kubernetes_version.is_empty() {
                return Some("wizard.blocked.k8sVersion");
            }
            None
        }
        WizardStep::Nodes => {
            if form.nodes.is_empty()
                || form
                    .nodes
                    .iter()
                    .any(|n| n.address.is_empty() || n.name.is_empty())
            {
                return Some("wizard.blocked.nodes");
            }
            let names: BTreeSet<&str> = form.nodes.iter().map(|n| n.name.as_str()).collect();
            if names.len() != form.nodes.len() {
                return Some("wizard.blocked.nodeNames");
            }
            let addresses: BTreeSet<&str> = form.nodes.iter().map(|n| n.address.as_str()).collect();
            if addresses.len() != form.nodes.len() {
                return Some("wizard.blocked.nodeAddresses");
            }
            None
        }
        WizardStep::Auth => {
            if form.ssh_user.is_empty() {
                return Some("wizard.blocked.sshUser");
            }
            match form.auth_method.as_str() {
                "password-env" if form.password_env.is_empty() => Some("wizard.blocked.password"),
                "password-file" if form.password_file.is_empty() => Some("wizard.blocked.password"),
                "key" if form.key_path.is_empty() => Some("wizard.blocked.key"),
                _ => None,
            }
        }
        WizardStep::Network => form.cni.is_empty().then_some("wizard.blocked.cni"),
        WizardStep::Components => (form.registry_choice == "external"
            && form.external_registry_address.is_empty())
        .then_some("wizard.blocked.registryAddress"),
        WizardStep::Offline => match form.package_mode.as_str() {
            "existing" if form.package_id.is_none() => Some("wizard.blocked.package"),
            "uri" if form.package_uri.is_empty() => Some("wizard.blocked.package"),
            _ => None,
        },
        WizardStep::Review | WizardStep::Confirm => None,
    }
}

pub type CapabilityIndex = BTreeMap<String, CapabilityRow>;

pub fn index_capabilities(rows: Vec<CapabilityRow>) -> CapabilityIndex {
    rows.into_iter().map(|row| (row.id.clone(), row)).collect()
}

fn distribution_api(distribution: &str) -> &str {
    match distribution {
        "kubeadm" => "k8s",
        other => other,
    }
}

pub fn component_blocked(
    index: &CapabilityIndex,
    component_id: &str,
    distribution: &str,
) -> Option<&'static str> {
    let row = index.get(component_id)?;
    let api = distribution_api(distribution);
    if !row.distributions.iter().any(|d| d == api) {
        return Some("wizard.capability.distribution");
    }
    None
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OptionSpec {
    pub value: &'static str,
    pub component_id: Option<&'static str>,
    pub title_key: &'static str,
}

pub const CNI_OPTIONS: &[OptionSpec] = &[
    OptionSpec {
        value: "calico",
        component_id: Some("cni/calico"),
        title_key: "wizard.cni.calico",
    },
    OptionSpec {
        value: "flannel",
        component_id: Some("cni/flannel"),
        title_key: "wizard.cni.flannel",
    },
    OptionSpec {
        value: "cilium",
        component_id: Some("cni/cilium"),
        title_key: "wizard.cni.cilium",
    },
    OptionSpec {
        value: "kube-ovn",
        component_id: Some("cni/kube-ovn"),
        title_key: "wizard.cni.kubeOvn",
    },
    OptionSpec {
        value: "none",
        component_id: Some("cni/none"),
        title_key: "wizard.cni.none",
    },
];

pub const RUNTIME_OPTIONS: &[OptionSpec] = &[
    OptionSpec {
        value: "containerd",
        component_id: Some("runtime/containerd"),
        title_key: "wizard.runtime.containerd",
    },
    OptionSpec {
        value: "crio",
        component_id: Some("runtime/crio"),
        title_key: "wizard.runtime.crio",
    },
];

pub const HA_OPTIONS: &[OptionSpec] = &[
    OptionSpec {
        value: "none",
        component_id: Some("ha/external-endpoint"),
        title_key: "wizard.network.ha.none",
    },
    OptionSpec {
        value: "kube-vip",
        component_id: Some("ha/kube-vip"),
        title_key: "wizard.network.ha.kube-vip",
    },
    OptionSpec {
        value: "kurin-lb",
        component_id: Some("ha/kurin-lb"),
        title_key: "wizard.network.ha.kurin-lb",
    },
];

pub const REGISTRY_OPTIONS: &[OptionSpec] = &[
    OptionSpec {
        value: "none",
        component_id: None,
        title_key: "wizard.components.registry.none",
    },
    OptionSpec {
        value: "zot",
        component_id: Some("registry/zot"),
        title_key: "wizard.components.registry.zot",
    },
    OptionSpec {
        value: "docker-registry",
        component_id: Some("registry/docker-registry"),
        title_key: "wizard.components.registry.docker-registry",
    },
    OptionSpec {
        value: "harbor",
        component_id: Some("registry/harbor"),
        title_key: "wizard.components.registry.harbor",
    },
    OptionSpec {
        value: "external",
        component_id: Some("registry/external"),
        title_key: "wizard.components.registry.external",
    },
];

/// Returns the disabled-reason i18n key when a component is unsupported for the current
/// distribution or marked `online-only` while an offline package is selected.
pub fn option_disabled(
    index: &CapabilityIndex,
    component_id: Option<&str>,
    distribution: &str,
    offline_selected: bool,
) -> Option<&'static str> {
    let id = component_id?;
    if let Some(reason) = component_blocked(index, id, distribution) {
        return Some(reason);
    }
    if offline_selected && index.get(id).map(|r| r.offline.as_str()) == Some("online-only") {
        return Some("wizard.capability.offline");
    }
    None
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PackageCoverageIssue {
    pub severity: &'static str,
    pub message_key: &'static str,
    pub vars: Vec<(&'static str, String)>,
}

/// Compare a selected offline package against the chosen version, distribution, and node archs.
pub fn check_package_coverage(
    pkg: Option<&PackageView>,
    form: &WizardForm,
    archs: &[String],
) -> Vec<PackageCoverageIssue> {
    let Some(pkg) = pkg else {
        return Vec::new();
    };
    let mut issues = Vec::new();
    let wanted_version = form
        .kubernetes_version
        .strip_prefix('v')
        .unwrap_or(&form.kubernetes_version);
    if !pkg.version.is_empty() && pkg.version != wanted_version {
        issues.push(PackageCoverageIssue {
            severity: "error",
            message_key: "wizard.package.versionMismatch",
            vars: vec![
                ("have", pkg.version.clone()),
                ("want", wanted_version.to_string()),
            ],
        });
    }
    if !pkg.distribution.is_empty() && pkg.distribution != form.distribution {
        issues.push(PackageCoverageIssue {
            severity: "error",
            message_key: "wizard.package.distributionMismatch",
            vars: vec![
                ("have", pkg.distribution.clone()),
                ("want", form.distribution.clone()),
            ],
        });
    }
    if !archs.is_empty() {
        let missing: Vec<&str> = archs
            .iter()
            .filter(|a| !pkg.arch.iter().any(|pa| pa == *a))
            .map(String::as_str)
            .collect();
        if !missing.is_empty() {
            issues.push(PackageCoverageIssue {
                severity: "error",
                message_key: "wizard.package.archMismatch",
                vars: vec![("arch", missing.join(", "))],
            });
        }
    }
    issues
}

/// Transitive dependency closure of selected addons (including the selected addons themselves).
pub fn addon_closure(catalog: &[CatalogAddon], selected: &[String]) -> BTreeSet<String> {
    let by_name: BTreeMap<&str, &CatalogAddon> =
        catalog.iter().map(|a| (a.name.as_str(), a)).collect();
    let mut needed = BTreeSet::new();
    let mut queue: Vec<String> = selected.to_vec();
    while let Some(name) = queue.pop() {
        if !needed.insert(name.clone()) {
            continue;
        }
        if let Some(entry) = by_name.get(name.as_str()) {
            for dep in &entry.requires {
                if !needed.contains(dep) {
                    queue.push(dep.clone());
                }
            }
        }
    }
    needed
}

/// Bidirectional conflict check between `name` and all other currently selected addons.
pub fn addon_conflicts_with(
    catalog: &[CatalogAddon],
    selected: &[String],
    name: &str,
) -> Vec<String> {
    let by_name: BTreeMap<&str, &CatalogAddon> =
        catalog.iter().map(|a| (a.name.as_str(), a)).collect();
    let mine: &[String] = by_name
        .get(name)
        .map(|entry| entry.conflicts.as_slice())
        .unwrap_or(&[]);
    let active: Vec<&str> = selected
        .iter()
        .map(String::as_str)
        .filter(|s| *s != name)
        .collect();
    let mut conflicts = Vec::new();
    for m in mine {
        if active.contains(&m.as_str()) {
            conflicts.push(m.clone());
        }
    }
    for a in active {
        let reverse_conflict = by_name
            .get(a)
            .map(|entry| entry.conflicts.iter().any(|c| c == name))
            .unwrap_or(false);
        if reverse_conflict {
            conflicts.push(a.to_string());
        }
    }
    conflicts
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn complete_form() -> WizardForm {
        let mut form = empty_form();
        form.name = "prod".to_string();
        form.kubernetes_version = "1.33.1".to_string();
        form.cni = "calico".to_string();
        form.nodes = vec![
            build_node_row("cp-1", "192.168.10.11", NodeRoleForm::ControlPlane),
            build_node_row("worker-1", "192.168.10.21", NodeRoleForm::Worker),
        ];
        form.key_path = "/root/.ssh/id_ed25519".to_string();
        form.package_mode = "online".to_string();
        form
    }

    fn sample_addon(name: &str, requires: &[&str], conflicts: &[&str]) -> CatalogAddon {
        CatalogAddon {
            name: name.to_string(),
            version: "1".to_string(),
            title: None,
            description: String::new(),
            category: "x".to_string(),
            icon: None,
            namespace: "x".to_string(),
            requires: requires.iter().map(|s| (*s).to_string()).collect(),
            conflicts: conflicts.iter().map(|s| (*s).to_string()).collect(),
            values_schema: json!({}),
            origin: "builtin".to_string(),
        }
    }

    fn sample_package() -> PackageView {
        PackageView {
            id: "pkg-1".to_string(),
            source: "file:///base.tar.zst".to_string(),
            origin: "imported".to_string(),
            kind: "base".to_string(),
            name: "base".to_string(),
            version: "1.33.1".to_string(),
            distribution: "kubeadm".to_string(),
            arch: vec!["amd64".to_string()],
            size: 1,
            index: "sha256:x".to_string(),
            signatures: 0,
            sbom: None,
            created_at: "2026-10-20T08:00:00.000Z".to_string(),
            verified_at: "2026-10-20T08:01:00.000Z".to_string(),
        }
    }

    #[test]
    fn step_blocked_validates_every_step() {
        assert_eq!(
            step_blocked(WizardStep::Template, &empty_form()),
            Some("wizard.blocked.template")
        );

        let mut basic = empty_form();
        assert_eq!(
            step_blocked(WizardStep::Basic, &basic),
            Some("wizard.blocked.name")
        );
        basic.name = "Prod".to_string();
        assert_eq!(
            step_blocked(WizardStep::Basic, &basic),
            Some("wizard.blocked.name")
        );
        basic.name = "prod".to_string();
        assert_eq!(
            step_blocked(WizardStep::Basic, &basic),
            Some("wizard.blocked.k8sVersion")
        );
        basic.kubernetes_version = "1.33.1".to_string();
        assert_eq!(step_blocked(WizardStep::Basic, &basic), None);

        let form = complete_form();
        assert_eq!(step_blocked(WizardStep::Nodes, &form), None);
        let mut no_nodes = form.clone();
        no_nodes.nodes.clear();
        assert_eq!(
            step_blocked(WizardStep::Nodes, &no_nodes),
            Some("wizard.blocked.nodes")
        );
        let mut empty_addr = form.clone();
        empty_addr.nodes[0].address.clear();
        assert_eq!(
            step_blocked(WizardStep::Nodes, &empty_addr),
            Some("wizard.blocked.nodes")
        );
        let mut dup_name = form.clone();
        let mut extra = dup_name.nodes[0].clone();
        extra.address = "192.168.10.99".to_string();
        dup_name.nodes.push(extra);
        assert_eq!(
            step_blocked(WizardStep::Nodes, &dup_name),
            Some("wizard.blocked.nodeNames")
        );
        let mut dup_addr = form.clone();
        let mut extra_addr = dup_addr.nodes[1].clone();
        extra_addr.name = "other".to_string();
        dup_addr.nodes.push(extra_addr);
        assert_eq!(
            step_blocked(WizardStep::Nodes, &dup_addr),
            Some("wizard.blocked.nodeAddresses")
        );

        assert_eq!(step_blocked(WizardStep::Auth, &form), None);
        let mut no_key = form.clone();
        no_key.key_path.clear();
        assert_eq!(
            step_blocked(WizardStep::Auth, &no_key),
            Some("wizard.blocked.key")
        );
        let mut no_pw_env = form.clone();
        no_pw_env.auth_method = "password-env".to_string();
        assert_eq!(
            step_blocked(WizardStep::Auth, &no_pw_env),
            Some("wizard.blocked.password")
        );
        let mut no_pw_file = form.clone();
        no_pw_file.auth_method = "password-file".to_string();
        assert_eq!(
            step_blocked(WizardStep::Auth, &no_pw_file),
            Some("wizard.blocked.password")
        );

        let mut no_cni = form.clone();
        no_cni.cni.clear();
        assert_eq!(
            step_blocked(WizardStep::Network, &no_cni),
            Some("wizard.blocked.cni")
        );
        let mut ext_reg = form.clone();
        ext_reg.registry_choice = "external".to_string();
        assert_eq!(
            step_blocked(WizardStep::Components, &ext_reg),
            Some("wizard.blocked.registryAddress")
        );
        let mut existing_pkg = form.clone();
        existing_pkg.package_mode = "existing".to_string();
        assert_eq!(
            step_blocked(WizardStep::Offline, &existing_pkg),
            Some("wizard.blocked.package")
        );
        let mut uri_pkg = form.clone();
        uri_pkg.package_mode = "uri".to_string();
        assert_eq!(
            step_blocked(WizardStep::Offline, &uri_pkg),
            Some("wizard.blocked.package")
        );
    }

    #[test]
    fn template_prefill_matches_spec() {
        let mut ha = empty_form();
        apply_template(&mut ha, TemplateId::HaKubeVip);
        assert_eq!(ha.template, Some(TemplateId::HaKubeVip));
        assert_eq!(ha.distribution, "kubeadm");
        assert_eq!(ha.cni, "calico");
        assert_eq!(ha.ha_mode, "kube-vip");
        assert_eq!(ha.control_plane_count, 3);

        let mut k3s = empty_form();
        apply_template(&mut k3s, TemplateId::K3sEdge);
        assert_eq!(k3s.distribution, "k3s");
        assert_eq!(k3s.cni, "flannel");
        assert_eq!(k3s.ha_mode, "kube-vip");
        assert_eq!(k3s.worker_count, 2);
    }

    #[test]
    fn option_disabled_checks_distribution_and_offline() {
        let caps = index_capabilities(vec![
            CapabilityRow {
                id: "cni/calico".to_string(),
                kind: "cni".to_string(),
                distributions: vec!["k8s".to_string()],
                archs: vec!["amd64".to_string(), "arm64".to_string()],
                offline: "bundle".to_string(),
                zones: vec!["global".to_string(), "cn".to_string()],
                ops: vec!["create".to_string()],
            },
            CapabilityRow {
                id: "cni/flannel".to_string(),
                kind: "cni".to_string(),
                distributions: vec!["k8s".to_string(), "k3s".to_string()],
                archs: vec!["amd64".to_string(), "arm64".to_string()],
                offline: "bundle".to_string(),
                zones: vec!["global".to_string(), "cn".to_string()],
                ops: vec!["create".to_string()],
            },
            CapabilityRow {
                id: "cni/kube-ovn".to_string(),
                kind: "cni".to_string(),
                distributions: vec!["k8s".to_string()],
                archs: vec!["amd64".to_string(), "arm64".to_string()],
                offline: "online-only".to_string(),
                zones: vec!["global".to_string(), "cn".to_string()],
                ops: vec!["create".to_string()],
            },
        ]);

        assert_eq!(
            option_disabled(&caps, Some("cni/calico"), "k3s", false),
            Some("wizard.capability.distribution")
        );
        assert_eq!(
            option_disabled(&caps, Some("cni/flannel"), "k3s", false),
            None
        );
        assert_eq!(
            option_disabled(&caps, Some("cni/calico"), "kubeadm", false),
            None
        );
        assert_eq!(
            option_disabled(&caps, Some("cni/kube-ovn"), "kubeadm", true),
            Some("wizard.capability.offline")
        );
        assert_eq!(
            option_disabled(&caps, Some("cni/kube-ovn"), "kubeadm", false),
            None
        );
        assert_eq!(
            CNI_OPTIONS.iter().map(|o| o.value).collect::<Vec<_>>(),
            vec!["calico", "flannel", "cilium", "kube-ovn", "none"]
        );
    }

    #[test]
    fn check_package_coverage_detects_mismatches() {
        let form = complete_form();
        let pkg = sample_package();
        assert!(check_package_coverage(Some(&pkg), &form, &[]).is_empty());

        let mut bad_ver = pkg.clone();
        bad_ver.version = "1.32.0".to_string();
        let issues = check_package_coverage(Some(&bad_ver), &form, &[]);
        assert_eq!(issues.len(), 1);
        assert_eq!(issues[0].message_key, "wizard.package.versionMismatch");
        assert_eq!(
            issues[0].vars,
            vec![
                ("have", "1.32.0".to_string()),
                ("want", "1.33.1".to_string())
            ]
        );

        let mut bad_distro = pkg.clone();
        bad_distro.distribution = "k3s".to_string();
        let issues = check_package_coverage(Some(&bad_distro), &form, &[]);
        assert_eq!(issues[0].message_key, "wizard.package.distributionMismatch");

        let issues = check_package_coverage(Some(&pkg), &form, &["arm64".to_string()]);
        assert_eq!(issues[0].message_key, "wizard.package.archMismatch");
        assert_eq!(issues[0].vars, vec![("arch", "arm64".to_string())]);
    }

    #[test]
    fn addon_closure_and_bidirectional_conflicts() {
        let catalog = vec![
            sample_addon("a", &["b"], &[]),
            sample_addon("b", &[], &[]),
            sample_addon("c", &[], &["a"]),
        ];
        let closure: Vec<String> = addon_closure(&catalog, &["a".to_string()])
            .into_iter()
            .collect();
        assert_eq!(closure, vec!["a", "b"]);
        assert_eq!(
            addon_conflicts_with(&catalog, &["a".to_string()], "c"),
            vec!["a"]
        );
        assert_eq!(
            addon_conflicts_with(&catalog, &["c".to_string()], "a"),
            vec!["c"]
        );
        assert!(addon_conflicts_with(&catalog, &["b".to_string()], "a").is_empty());
    }
}
