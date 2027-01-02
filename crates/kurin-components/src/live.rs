//! Live Kubernetes API discovery, Helm addon reconciliation, config synthesis
//! and comment-preserving config synchronization.
//!
//! Everything here degrades gracefully on `403 Forbidden` / `404 NotFound` for
//! optional probes (`kube-system/kubeadm-config`, `kube-system/kurin-state`,
//! `secrets`, `daemonsets`) so a cluster adopted with a minimal read-only
//! kubeconfig still succeeds.

use std::collections::{BTreeMap, BTreeSet};
use std::net::IpAddr;

use kurin_config::v1alpha2::BUILTIN_ADDONS;
use kurin_config::{CniConfig, Distribution, NodeRole, RuntimeKind, SshAuth};
use kurin_kube::{Gvk, ObjRef, ALL_NAMESPACES};
use miette::Result;
use serde_json::Value;
use toml_edit::{DocumentMut, Item, Table, Value as TomlValue};

use crate::addon::AddonRecord;
use crate::tasks::post;

const DEFAULT_POD_CIDR: &str = "10.233.64.0/18";
const DEFAULT_SERVICE_CIDR: &str = "10.233.0.0/18";
const DEFAULT_DNS_DOMAIN: &str = "cluster.local";

/// One node observed from `GET /api/v1/nodes`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveNode {
    pub name: String,
    pub role: NodeRole,
    pub address: String,
    pub kubelet_version: String,
    pub runtime: RuntimeKind,
    pub arch: Option<String>,
    pub os_image: Option<String>,
    pub ready: bool,
}

/// Cluster topology and settings probed live from the Kubernetes API.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveClusterSnapshot {
    pub distribution: Distribution,
    /// Clean semver without leading `v` or `+k3s...` suffix (e.g. `1.38.0`).
    pub kubernetes_version: String,
    /// Raw `gitVersion` string reported by `/version` (e.g. `v1.38.0+k3s1`).
    pub raw_git_version: String,
    pub runtime: RuntimeKind,
    pub pod_cidr: String,
    pub service_cidr: String,
    pub dns_domain: String,
    pub cni: CniConfig,
    pub vip: Option<String>,
    pub nodes: Vec<LiveNode>,
}

/// Diff summary produced by [`sync_toml_with_live`].
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize)]
pub struct SyncSummary {
    pub changed: bool,
    pub version_from: Option<String>,
    pub version_to: Option<String>,
    pub nodes_added: Vec<String>,
    pub nodes_removed: Vec<String>,
    pub nodes_updated: Vec<String>,
}

fn is_optional_probe_error(err: &miette::Report) -> bool {
    let msg = format!("{err:#}").to_ascii_lowercase();
    msg.contains("forbidden")
        || msg.contains("403")
        || msg.contains("not found")
        || msg.contains("404")
}

/// Normalize a Kubernetes `gitVersion` string (e.g. `v1.38.0+k3s1`) into its
/// clean base semver (`1.38.0`).
pub fn normalize_k8s_version(raw: &str) -> String {
    let trimmed = raw.trim().trim_start_matches('v');
    match trimmed.split_once(['+', '-']) {
        Some((base, _)) if !base.is_empty() => base.to_string(),
        _ => trimmed.to_string(),
    }
}

/// Probe a running cluster purely through a [`kurin_kube::ClusterApi`] handle.
pub async fn inspect_live(api: &dyn kurin_kube::ClusterApi) -> Result<LiveClusterSnapshot> {
    let raw_git_version = match api.get_raw("/version").await {
        Ok(body) => serde_json::from_str::<Value>(&body)
            .ok()
            .and_then(|v| {
                v.get("gitVersion")
                    .and_then(Value::as_str)
                    .map(str::to_string)
            })
            .unwrap_or_default(),
        Err(err) => {
            tracing::warn!("live inspect: /version unreadable ({err})");
            String::new()
        }
    };

    let node_items = api.list_json(&Gvk::core("v1", "Node"), None, None).await?;
    let mut nodes: Vec<LiveNode> = node_items.iter().filter_map(parse_live_node).collect();
    nodes.sort_by(|a, b| a.name.cmp(&b.name));

    let effective_raw_version = if !raw_git_version.is_empty() {
        raw_git_version
    } else {
        nodes
            .iter()
            .find(|n| !n.kubelet_version.is_empty())
            .map(|n| n.kubelet_version.clone())
            .unwrap_or_else(|| "v1.38.0".to_string())
    };
    let kubernetes_version = normalize_k8s_version(&effective_raw_version);
    let distribution = if effective_raw_version.to_ascii_lowercase().contains("k3s")
        || nodes
            .iter()
            .any(|n| n.kubelet_version.to_ascii_lowercase().contains("k3s"))
    {
        Distribution::K3s
    } else {
        Distribution::K8s
    };

    let runtime = nodes
        .iter()
        .find(|n| n.runtime == RuntimeKind::Crio)
        .map(|_| RuntimeKind::Crio)
        .unwrap_or(RuntimeKind::Containerd);

    // Best-effort kubeadm-config ConfigMap read for CIDRs, dnsDomain and VIP.
    let mut pod_cidr = DEFAULT_POD_CIDR.to_string();
    let mut service_cidr = DEFAULT_SERVICE_CIDR.to_string();
    let mut dns_domain = DEFAULT_DNS_DOMAIN.to_string();
    let mut vip = None;

    let kubeadm_ref = ObjRef::namespaced("v1", "ConfigMap", "kube-system", "kubeadm-config");
    match api.get_json(&kubeadm_ref).await {
        Ok(Some(cm)) => {
            if let Some(cfg_yaml) = cm
                .pointer("/data/ClusterConfiguration")
                .and_then(Value::as_str)
            {
                parse_kubeadm_config(
                    cfg_yaml,
                    &mut pod_cidr,
                    &mut service_cidr,
                    &mut dns_domain,
                    &mut vip,
                );
            }
        }
        Ok(None) => {}
        Err(err) => {
            if !is_optional_probe_error(&err) {
                tracing::warn!("live inspect: kubeadm-config unreadable ({err})");
            }
        }
    }

    let cni = detect_cni(api).await;

    Ok(LiveClusterSnapshot {
        distribution,
        kubernetes_version,
        raw_git_version: effective_raw_version,
        runtime,
        pod_cidr,
        service_cidr,
        dns_domain,
        cni,
        vip,
        nodes,
    })
}

fn parse_live_node(item: &Value) -> Option<LiveNode> {
    let name = item
        .pointer("/metadata/name")
        .and_then(Value::as_str)?
        .to_string();
    let empty = serde_json::Map::new();
    let labels = item
        .pointer("/metadata/labels")
        .and_then(Value::as_object)
        .unwrap_or(&empty);
    let is_cp = labels.keys().any(|k| {
        k == "node-role.kubernetes.io/control-plane" || k == "node-role.kubernetes.io/master"
    });
    let role = if is_cp {
        NodeRole::ControlPlane
    } else {
        NodeRole::Worker
    };
    let address = item
        .pointer("/status/addresses")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .find(|a| a.get("type").and_then(Value::as_str) == Some("InternalIP"))
        .and_then(|a| a.get("address"))
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let kubelet_version = item
        .pointer("/status/nodeInfo/kubeletVersion")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let container_runtime = item
        .pointer("/status/nodeInfo/containerRuntimeVersion")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let runtime = if container_runtime.to_ascii_lowercase().starts_with("cri-o") {
        RuntimeKind::Crio
    } else {
        RuntimeKind::Containerd
    };
    let arch = item
        .pointer("/status/nodeInfo/architecture")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let os_image = item
        .pointer("/status/nodeInfo/osImage")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let ready = item
        .pointer("/status/conditions")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .any(|c| {
            c.get("type").and_then(Value::as_str) == Some("Ready")
                && c.get("status").and_then(Value::as_str) == Some("True")
        });
    Some(LiveNode {
        name,
        role,
        address,
        kubelet_version,
        runtime,
        arch,
        os_image,
        ready,
    })
}

fn parse_kubeadm_config(
    yaml: &str,
    pod_cidr: &mut String,
    service_cidr: &mut String,
    dns_domain: &mut String,
    vip: &mut Option<String>,
) {
    let Ok(val) = serde_yml::from_str::<serde_yml::Value>(yaml) else {
        return;
    };
    if let Some(net) = val.get("networking") {
        if let Some(s) = net.get("podSubnet").and_then(|v| v.as_str()) {
            if !s.trim().is_empty() {
                *pod_cidr = s.trim().to_string();
            }
        }
        if let Some(s) = net.get("serviceSubnet").and_then(|v| v.as_str()) {
            if !s.trim().is_empty() {
                *service_cidr = s.trim().to_string();
            }
        }
        if let Some(s) = net.get("dnsDomain").and_then(|v| v.as_str()) {
            if !s.trim().is_empty() {
                *dns_domain = s.trim().to_string();
            }
        }
    }
    if let Some(endpoint) = val.get("controlPlaneEndpoint").and_then(|v| v.as_str()) {
        let host = endpoint
            .trim()
            .trim_start_matches("https://")
            .trim_start_matches("http://");
        let host = match host.rsplit_once(':') {
            Some((h, port)) if port.chars().all(|c| c.is_ascii_digit()) => h,
            _ => host,
        };
        let host = host.trim_matches(['[', ']']);
        if host.parse::<IpAddr>().is_ok() {
            *vip = Some(host.to_string());
        }
    }
}

async fn detect_cni(api: &dyn kurin_kube::ClusterApi) -> CniConfig {
    let namespaces = ["kube-system", "calico-system", "kube-flannel"];
    let ds_gvk = Gvk::new("apps", "v1", "DaemonSet");
    let pod_gvk = Gvk::core("v1", "Pod");
    let mut names = Vec::new();
    for ns in namespaces {
        if let Ok(items) = api.list_json(&ds_gvk, Some(ns), None).await {
            for item in items {
                if let Some(name) = item.pointer("/metadata/name").and_then(Value::as_str) {
                    names.push(name.to_ascii_lowercase());
                }
            }
        }
    }
    if names.is_empty() {
        for ns in namespaces {
            if let Ok(items) = api.list_json(&pod_gvk, Some(ns), None).await {
                for item in items {
                    if let Some(name) = item.pointer("/metadata/name").and_then(Value::as_str) {
                        names.push(name.to_ascii_lowercase());
                    }
                }
            }
        }
    }
    if names.iter().any(|n| n.contains("cilium")) {
        CniConfig::Cilium
    } else if names.iter().any(|n| n.contains("calico")) {
        CniConfig::Calico
    } else if names.iter().any(|n| n.contains("flannel")) {
        CniConfig::Flannel
    } else if names
        .iter()
        .any(|n| n.contains("kube-ovn") || n.contains("ovn-cni"))
    {
        CniConfig::KubeOvn
    } else {
        CniConfig::None
    }
}

/// Discover installed addons by reconciling optional `kurin-state` entries
/// against live Helm release secrets (`owner=helm`, `status=deployed`).
///
/// Degrades gracefully when `kurin-state` or `secrets` cannot be read (403/404).
pub async fn discover_live_addons(
    api: &dyn kurin_kube::ClusterApi,
) -> BTreeMap<String, AddonRecord> {
    let mut inventory = BTreeMap::new();
    match post::read_state(api).await {
        Ok(Some(state)) => {
            for (name, value) in state.addons {
                match serde_json::from_value::<AddonRecord>(value) {
                    Ok(record) => {
                        inventory.insert(name, record);
                    }
                    Err(err) => {
                        tracing::warn!(addon = %name, "kurin-state addon entry invalid: {err}");
                    }
                }
            }
        }
        Ok(None) => {}
        Err(err) => {
            if !is_optional_probe_error(&err) {
                tracing::warn!("live addons: kurin-state unreadable ({err})");
            }
        }
    }

    let secrets = match api
        .list_json(
            &Gvk::core("v1", "Secret"),
            Some(ALL_NAMESPACES),
            Some("owner=helm"),
        )
        .await
    {
        Ok(items) => items,
        Err(err) => {
            if !is_optional_probe_error(&err) {
                tracing::warn!("live addons: helm secrets unreadable ({err})");
            }
            return inventory;
        }
    };

    // Latest deployed revision per release name.
    let mut deployed: BTreeMap<String, (u64, String, String)> = BTreeMap::new();
    for secret in secrets {
        let Some(labels) = secret
            .pointer("/metadata/labels")
            .and_then(Value::as_object)
        else {
            continue;
        };
        if labels.get("status").and_then(Value::as_str) != Some("deployed") {
            continue;
        }
        let Some(rel_name) = labels.get("name").and_then(Value::as_str) else {
            continue;
        };
        let rev = labels
            .get("version")
            .and_then(Value::as_str)
            .and_then(|v| v.parse::<u64>().ok())
            .unwrap_or(1);
        let ns = secret
            .pointer("/metadata/namespace")
            .and_then(Value::as_str)
            .unwrap_or("default")
            .to_string();
        let ts = secret
            .pointer("/metadata/creationTimestamp")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let entry = deployed
            .entry(rel_name.to_string())
            .or_insert_with(|| (rev, ns.clone(), ts.clone()));
        if rev >= entry.0 {
            *entry = (rev, ns, ts);
        }
    }

    let deployed_names: BTreeSet<&str> = deployed.keys().map(String::as_str).collect();
    // Drop stale built-in Helm addon entries whose release was uninstalled out-of-band.
    inventory.retain(|name, record| {
        if record.release.is_some() && BUILTIN_ADDONS.contains(&name.as_str()) {
            let rel = record.release.as_deref().unwrap_or(name.as_str());
            deployed_names.contains(rel) || deployed_names.contains(name.as_str())
        } else {
            true
        }
    });

    // Add live-discovered deployed Helm releases that match built-in addons
    // (including upstream's standard `eg` release name inside `envoy-gateway-system`).
    for (rel_name, (rev, namespace, installed_at)) in deployed {
        let addon_name = if BUILTIN_ADDONS.contains(&rel_name.as_str()) {
            rel_name.as_str()
        } else if rel_name == "eg" && namespace == "envoy-gateway-system" {
            "envoy-gateway"
        } else {
            continue;
        };
        if !inventory.contains_key(addon_name) {
            inventory.insert(
                addon_name.to_string(),
                AddonRecord {
                    version: format!("helm-rev-{rev}"),
                    values_digest: "live-helm".to_string(),
                    namespace,
                    release: Some(rel_name),
                    objects: Vec::new(),
                    keep: Vec::new(),
                    installed_at,
                },
            );
        }
    }

    inventory
}

fn cni_kind_str(cni: &CniConfig) -> &'static str {
    match cni {
        CniConfig::Calico => "calico",
        CniConfig::Flannel => "flannel",
        CniConfig::Cilium => "cilium",
        CniConfig::KubeOvn => "kube-ovn",
        CniConfig::None => "none",
    }
}

fn role_str(role: NodeRole) -> &'static str {
    match role {
        NodeRole::ControlPlane => "control-plane",
        NodeRole::Lb => "lb",
        NodeRole::Registry => "registry",
        NodeRole::Worker => "worker",
    }
}

fn quote_toml_key(key: &str) -> String {
    if !key.is_empty()
        && key
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        key.to_string()
    } else {
        toml_edit::Key::new(key).to_string()
    }
}

fn escape_toml_str(s: &str) -> String {
    TomlValue::from(s).to_string()
}

/// Render a valid `v1alpha2` TOML document from a live cluster snapshot.
pub fn render_discovered_toml(
    name: &str,
    live: &LiveClusterSnapshot,
    ssh_auth: Option<&SshAuth>,
    state_record: bool,
) -> String {
    let mut out = String::new();
    out.push_str("version = \"v1alpha2\"\n");
    out.push_str(&format!("name = {}\n", escape_toml_str(name)));
    if !state_record {
        out.push_str("state-record = false\n");
    }

    let dist = match live.distribution {
        Distribution::K3s => "k3s",
        Distribution::K8s => "kubeadm",
    };
    let runtime = match live.runtime {
        RuntimeKind::Crio => "crio",
        RuntimeKind::Containerd => "containerd",
    };

    out.push_str(&format!(
        "\n[kubernetes]\nversion = {}\ndistribution = \"{dist}\"\n",
        escape_toml_str(&live.kubernetes_version)
    ));
    if live.distribution == Distribution::K8s {
        out.push_str(&format!("\n[runtime]\nkind = \"{runtime}\"\n"));
    }
    out.push_str(&format!(
        "\n[network]\npod-cidr = {}\nservice-cidr = {}\ndns-domain = {}\n\n[network.cni]\nkind = \"{}\"\n",
        escape_toml_str(&live.pod_cidr),
        escape_toml_str(&live.service_cidr),
        escape_toml_str(&live.dns_domain),
        cni_kind_str(&live.cni),
    ));

    let cp_count = live
        .nodes
        .iter()
        .filter(|n| n.role == NodeRole::ControlPlane)
        .count();
    // Respect ha/kube-vip & ha/external-endpoint validation rules:
    // - single control plane must NOT set ha.vip
    // - multi-CP with a non-colliding VIP uses external-endpoint (already managed externally)
    // - multi-CP without VIP omits [ha] (allowed stacked control plane)
    if cp_count > 1 {
        if let Some(vip) = live.vip.as_deref() {
            let collides = live.nodes.iter().any(|n| n.address == vip);
            if !collides {
                out.push_str(&format!(
                    "\n[ha]\nmode = \"external-endpoint\"\nvip = {}\n",
                    escape_toml_str(vip)
                ));
            }
        }
    }

    out.push_str("\n[ssh]\nuser = \"root\"\nport = 22\n\n[ssh.auth]\n");
    match ssh_auth {
        Some(SshAuth::Password { password }) => {
            out.push_str("method = \"password\"\n");
            let val = match password {
                kurin_config::SecretRef::Literal(s) => escape_toml_str(s),
                kurin_config::SecretRef::Env { env } => {
                    format!("{{ env = {} }}", escape_toml_str(env))
                }
                kurin_config::SecretRef::File { file } => {
                    format!(
                        "{{ file = {} }}",
                        escape_toml_str(&file.display().to_string())
                    )
                }
            };
            out.push_str(&format!("password = {val}\n"));
        }
        Some(SshAuth::PrivateKey {
            key_path,
            passphrase,
        }) => {
            out.push_str("method = \"private_key\"\n");
            out.push_str(&format!(
                "key-path = {}\n",
                escape_toml_str(&key_path.display().to_string())
            ));
            if let Some(pass) = passphrase {
                let val = match pass {
                    kurin_config::SecretRef::Literal(s) => escape_toml_str(s),
                    kurin_config::SecretRef::Env { env } => {
                        format!("{{ env = {} }}", escape_toml_str(env))
                    }
                    kurin_config::SecretRef::File { file } => {
                        format!(
                            "{{ file = {} }}",
                            escape_toml_str(&file.display().to_string())
                        )
                    }
                };
                out.push_str(&format!("passphrase = {val}\n"));
            }
        }
        Some(SshAuth::None) | None => {
            out.push_str("method = \"none\"\n");
        }
    }

    for node in &live.nodes {
        let addr = if node.address.is_empty() {
            "0.0.0.0"
        } else {
            node.address.as_str()
        };
        out.push_str(&format!(
            "\n[nodes.{}]\naddress = {}\nrole = \"{}\"\n",
            quote_toml_key(&node.name),
            escape_toml_str(addr),
            role_str(node.role),
        ));
        if let Some(arch) = node.arch.as_deref() {
            out.push_str(&format!("arch = {}\n", escape_toml_str(arch)));
        }
    }

    out
}

/// Synchronize an existing TOML config with observed live cluster state using
/// `toml_edit`, preserving comments, SSH credentials, addons, registry and key
/// order. Nodes with `role = "lb"` or `role = "registry"` are never removed.
pub fn sync_toml_with_live(
    existing_toml: &str,
    live: &LiveClusterSnapshot,
) -> Result<(String, SyncSummary)> {
    let mut doc: DocumentMut = existing_toml
        .parse()
        .map_err(|e: toml_edit::TomlError| miette::miette!("parse config TOML for sync: {e}"))?;
    let mut summary = SyncSummary::default();

    // 1. Kubernetes version
    let existing_ver = doc
        .get("kubernetes")
        .and_then(Item::as_table)
        .and_then(|t| t.get("version"))
        .and_then(Item::as_str)
        .map(normalize_k8s_version);
    if existing_ver.as_deref() != Some(live.kubernetes_version.as_str()) {
        summary.version_from = existing_ver;
        summary.version_to = Some(live.kubernetes_version.clone());
        let kube = doc
            .entry("kubernetes")
            .or_insert_with(|| Item::Table(Table::new()));
        if let Some(table) = kube.as_table_mut() {
            table.insert(
                "version",
                Item::Value(TomlValue::from(live.kubernetes_version.as_str())),
            );
        }
        summary.changed = true;
    }

    // 2. Nodes (preserve lb / registry nodes untouched)
    let live_by_name: BTreeMap<&str, &LiveNode> =
        live.nodes.iter().map(|n| (n.name.as_str(), n)).collect();
    let nodes_item = doc
        .entry("nodes")
        .or_insert_with(|| Item::Table(Table::new()));
    if let Some(nodes_table) = nodes_item.as_table_mut() {
        let existing_keys: Vec<String> = nodes_table.iter().map(|(k, _)| k.to_string()).collect();
        for key in existing_keys {
            let role = nodes_table
                .get(&key)
                .and_then(Item::as_table_like)
                .and_then(|t| t.get("role"))
                .and_then(Item::as_str)
                .unwrap_or("worker");
            if matches!(role, "lb" | "registry") {
                continue;
            }
            match live_by_name.get(key.as_str()) {
                None => {
                    nodes_table.remove(&key);
                    summary.nodes_removed.push(key);
                    summary.changed = true;
                }
                Some(live_node) => {
                    let mut updated = false;
                    if let Some(tbl) = nodes_table.get_mut(&key).and_then(Item::as_table_like_mut) {
                        let cur_addr = tbl.get("address").and_then(Item::as_str);
                        if !live_node.address.is_empty()
                            && cur_addr != Some(live_node.address.as_str())
                        {
                            tbl.insert(
                                "address",
                                Item::Value(TomlValue::from(live_node.address.as_str())),
                            );
                            updated = true;
                        }
                        let desired_role = role_str(live_node.role);
                        let cur_role = tbl.get("role").and_then(Item::as_str).unwrap_or("worker");
                        if cur_role != desired_role {
                            tbl.insert("role", Item::Value(TomlValue::from(desired_role)));
                            updated = true;
                        }
                        if let Some(arch) = live_node.arch.as_deref() {
                            if tbl.get("arch").is_none() {
                                tbl.insert("arch", Item::Value(TomlValue::from(arch)));
                            }
                        }
                    }
                    if updated {
                        summary.nodes_updated.push(key);
                        summary.changed = true;
                    }
                }
            }
        }

        for live_node in &live.nodes {
            if nodes_table.contains_key(&live_node.name) {
                continue;
            }
            let mut tbl = Table::new();
            let addr = if live_node.address.is_empty() {
                "0.0.0.0"
            } else {
                live_node.address.as_str()
            };
            tbl.insert("address", Item::Value(TomlValue::from(addr)));
            tbl.insert(
                "role",
                Item::Value(TomlValue::from(role_str(live_node.role))),
            );
            if let Some(arch) = live_node.arch.as_deref() {
                tbl.insert("arch", Item::Value(TomlValue::from(arch)));
            }
            nodes_table.insert(&live_node.name, Item::Table(tbl));
            summary.nodes_added.push(live_node.name.clone());
            summary.changed = true;
        }
    }

    summary.nodes_added.sort();
    summary.nodes_removed.sort();
    summary.nodes_updated.sort();

    Ok((doc.to_string(), summary))
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;
    use kurin_kube::{ApplyOpts, ApplyReport, ClusterApi, DeleteOpts, DynamicObject, LogOpts};

    struct MockApi {
        version: Option<String>,
        nodes: Vec<Value>,
        kubeadm_cm: Option<Value>,
        state_cm: Option<Value>,
        helm_secrets: std::result::Result<Vec<Value>, &'static str>,
        daemonsets: Vec<Value>,
    }

    #[async_trait]
    impl ClusterApi for MockApi {
        async fn apply(&self, _: &[DynamicObject], _: ApplyOpts) -> Result<ApplyReport> {
            unreachable!()
        }
        async fn delete(&self, _: &[ObjRef], _: DeleteOpts) -> Result<()> {
            unreachable!()
        }
        async fn get_json(&self, r: &ObjRef) -> Result<Option<Value>> {
            match (r.namespace.as_deref(), r.name.as_str()) {
                (Some("kube-system"), "kubeadm-config") => Ok(self.kubeadm_cm.clone()),
                (Some("kube-system"), "kurin-state") => Ok(self.state_cm.clone()),
                _ => Ok(None),
            }
        }
        async fn list_json(
            &self,
            gvk: &Gvk,
            ns: Option<&str>,
            selector: Option<&str>,
        ) -> Result<Vec<Value>> {
            match (gvk.kind.as_str(), ns, selector) {
                ("Node", _, _) => Ok(self.nodes.clone()),
                ("Secret", Some(ALL_NAMESPACES), Some("owner=helm")) => match &self.helm_secrets {
                    Ok(v) => Ok(v.clone()),
                    Err(msg) => Err(miette::miette!("{msg}")),
                },
                ("DaemonSet", Some("kube-system"), _) => Ok(self.daemonsets.clone()),
                _ => Ok(Vec::new()),
            }
        }
        async fn get_raw(&self, path: &str) -> Result<String> {
            if path == "/version" {
                if let Some(v) = &self.version {
                    return Ok(serde_json::json!({ "gitVersion": v }).to_string());
                }
            }
            Err(miette::miette!("not found"))
        }
        async fn pod_logs(
            &self,
            _: &ObjRef,
            _: LogOpts,
            _: &mut (dyn for<'a> FnMut(&'a str) + Send),
        ) -> Result<()> {
            unreachable!()
        }
    }

    fn node_json(name: &str, ip: &str, cp: bool, version: &str, runtime: &str) -> Value {
        let mut labels = serde_json::Map::new();
        if cp {
            labels.insert("node-role.kubernetes.io/control-plane".into(), "".into());
        }
        serde_json::json!({
            "metadata": { "name": name, "labels": labels },
            "status": {
                "addresses": [{ "type": "InternalIP", "address": ip }],
                "conditions": [{ "type": "Ready", "status": "True" }],
                "nodeInfo": {
                    "kubeletVersion": version,
                    "containerRuntimeVersion": runtime,
                    "architecture": "amd64",
                    "osImage": "Ubuntu 24.04"
                }
            }
        })
    }

    fn sample_live(cp_count: usize, vip: Option<&str>, dist: Distribution) -> LiveClusterSnapshot {
        let mut nodes = Vec::new();
        for i in 1..=cp_count {
            nodes.push(LiveNode {
                name: format!("cp-{i}"),
                role: NodeRole::ControlPlane,
                address: format!("10.0.0.{}", 10 + i),
                kubelet_version: if dist == Distribution::K3s {
                    "v1.35.1+k3s1".into()
                } else {
                    "v1.38.0".into()
                },
                runtime: RuntimeKind::Containerd,
                arch: Some("amd64".into()),
                os_image: Some("Ubuntu 24.04".into()),
                ready: true,
            });
        }
        nodes.push(LiveNode {
            name: "w-1".into(),
            role: NodeRole::Worker,
            address: "10.0.0.21".into(),
            kubelet_version: "v1.38.0".into(),
            runtime: RuntimeKind::Containerd,
            arch: Some("amd64".into()),
            os_image: Some("Ubuntu 24.04".into()),
            ready: true,
        });
        LiveClusterSnapshot {
            distribution: dist,
            kubernetes_version: if dist == Distribution::K3s {
                "1.35.1".into()
            } else {
                "1.38.0".into()
            },
            raw_git_version: if dist == Distribution::K3s {
                "v1.35.1+k3s1".into()
            } else {
                "v1.38.0".into()
            },
            runtime: RuntimeKind::Containerd,
            pod_cidr: DEFAULT_POD_CIDR.into(),
            service_cidr: DEFAULT_SERVICE_CIDR.into(),
            dns_domain: DEFAULT_DNS_DOMAIN.into(),
            cni: if dist == Distribution::K3s {
                CniConfig::None
            } else {
                CniConfig::Calico
            },
            vip: vip.map(str::to_string),
            nodes,
        }
    }

    #[test]
    fn render_discovered_toml_validates_for_single_ha_and_k3s() {
        for (name, live, state_record) in [
            (
                "single",
                sample_live(1, Some("10.0.0.11"), Distribution::K8s),
                false,
            ),
            (
                "ha-vip",
                sample_live(3, Some("10.0.0.100"), Distribution::K8s),
                true,
            ),
            ("ha-novip", sample_live(2, None, Distribution::K8s), false),
            ("k3s-one", sample_live(1, None, Distribution::K3s), false),
        ] {
            let toml = render_discovered_toml(name, &live, None, state_record);
            let spec = kurin_config::parse_str(std::path::Path::new("cluster.toml"), &toml)
                .unwrap_or_else(|e| panic!("{name} failed parse:\n{toml}\nerror: {e}"));
            crate::component::validate(&spec)
                .unwrap_or_else(|e| panic!("{name} failed validate:\n{toml}\nerror: {e}"));
            assert_eq!(spec.state_record, state_record, "{name}");
            assert!(!spec.has_ssh_credentials(), "{name}");
        }
    }

    #[test]
    fn sync_toml_updates_version_nodes_preserves_comments_lb_registry_and_is_idempotent() {
        let existing = r#"# cluster comment
version = "v1alpha2"
name = "demo"

[kubernetes]
version = "1.37.4"
distribution = "kubeadm"

[ssh]
user = "root"

[ssh.auth]
method = "none"

[nodes.cp-1]
address = "10.0.0.11"
role = "control-plane"

[nodes.old-worker]
address = "10.0.0.29"
role = "worker"

[nodes.lb-1]
address = "10.0.0.50"
role = "lb"

[nodes.reg-1]
address = "10.0.0.60"
role = "registry"
"#;
        let live = sample_live(1, None, Distribution::K8s);
        let (synced, summary) = sync_toml_with_live(existing, &live).expect("sync ok");
        assert!(summary.changed);
        assert_eq!(summary.version_from.as_deref(), Some("1.37.4"));
        assert_eq!(summary.version_to.as_deref(), Some("1.38.0"));
        assert_eq!(summary.nodes_added, vec!["w-1"]);
        assert_eq!(summary.nodes_removed, vec!["old-worker"]);
        assert!(synced.contains("# cluster comment"));
        assert!(synced.contains("[nodes.lb-1]"));
        assert!(synced.contains("[nodes.reg-1]"));
        assert!(synced.contains("[nodes.w-1]"));
        assert!(!synced.contains("[nodes.old-worker]"));

        // Second sync is a no-op.
        let (_, again) = sync_toml_with_live(&synced, &live).expect("sync idempotent");
        assert!(!again.changed);
    }

    #[tokio::test]
    async fn discover_live_addons_reconciles_helm_and_degrades_on_403() {
        let api_ok = MockApi {
            version: Some("v1.38.0".into()),
            nodes: vec![node_json(
                "cp-1",
                "10.0.0.11",
                true,
                "v1.38.0",
                "containerd://2.0",
            )],
            kubeadm_cm: None,
            state_cm: None,
            helm_secrets: Ok(vec![
                serde_json::json!({
                    "metadata": {
                        "namespace": "ingress-nginx",
                        "creationTimestamp": "2027-01-01T00:00:00Z",
                        "labels": {
                            "owner": "helm",
                            "name": "ingress-nginx",
                            "status": "deployed",
                            "version": "3"
                        }
                    }
                }),
                serde_json::json!({
                    "metadata": {
                        "namespace": "envoy-gateway-system",
                        "creationTimestamp": "2027-01-01T00:00:00Z",
                        "labels": {
                            "owner": "helm",
                            "name": "eg",
                            "status": "deployed",
                            "version": "1"
                        }
                    }
                }),
            ]),
            daemonsets: vec![serde_json::json!({ "metadata": { "name": "cilium" } })],
        };
        let addons = discover_live_addons(&api_ok).await;
        assert_eq!(addons["ingress-nginx"].version, "helm-rev-3");
        assert_eq!(addons["envoy-gateway"].version, "helm-rev-1");
        assert_eq!(addons["envoy-gateway"].release.as_deref(), Some("eg"));
        let live = inspect_live(&api_ok).await.expect("inspect ok");
        assert_eq!(live.cni, CniConfig::Cilium);
        assert_eq!(live.kubernetes_version, "1.38.0");

        let api_403 = MockApi {
            version: Some("v1.38.0".into()),
            nodes: vec![node_json(
                "cp-1",
                "10.0.0.11",
                true,
                "v1.38.0",
                "containerd://2.0",
            )],
            kubeadm_cm: None,
            state_cm: None,
            helm_secrets: Err("ApiError: Forbidden (403)"),
            daemonsets: Vec::new(),
        };
        assert!(discover_live_addons(&api_403).await.is_empty());
        assert!(inspect_live(&api_403).await.is_ok());
    }
}
