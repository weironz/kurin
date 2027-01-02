use std::collections::BTreeMap;

use kurin_api::{CatalogAddon, Diagnostic, NodeBody, PackageView, ProbeBody, RenderBody, SshBody};
use serde_json::Value;

use crate::wizard::model::{NodeRoleForm, NodeRow, WizardForm};
use crate::wizard::schema_form::{flatten_addon_values, toml_literal};

/// Parse a port string (`1..=65535`), returning `None` when empty or out of range.
pub fn port_or_none(text: &str) -> Option<u16> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    let port = trimmed.parse::<u16>().ok()?;
    (port > 0).then_some(port)
}

/// Parse `zone=a,env=prod` label strings into a sorted map, ignoring malformed segments.
pub fn parse_labels(text: &str) -> BTreeMap<String, String> {
    let mut labels = BTreeMap::new();
    for pair in text.split(|c: char| c == ';' || c == ',' || c.is_whitespace()) {
        if pair.is_empty() {
            continue;
        }
        let Some((key, value)) = pair.split_once('=') else {
            continue;
        };
        if !key.is_empty() && !value.is_empty() {
            labels.insert(key.to_string(), value.to_string());
        }
    }
    labels
}

/// Convert `POST /api/v1/nodes/parse` role strings into [`NodeRoleForm`].
pub fn parse_role_to_form(role: &str) -> NodeRoleForm {
    if role.starts_with("controlplane") || role == "cp" || role == "control-plane" {
        NodeRoleForm::ControlPlane
    } else if role == "lb" {
        NodeRoleForm::Lb
    } else if role == "registry" {
        NodeRoleForm::Registry
    } else {
        NodeRoleForm::Worker
    }
}

/// Parse 422 `ClientApiError.diagnostics_json` into typed [`Diagnostic`] rows.
pub fn parse_diagnostics(value: &Value, fallback_message: &str) -> Vec<Diagnostic> {
    if let Ok(list) = serde_json::from_value::<Vec<Diagnostic>>(value.clone()) {
        if !list.is_empty() {
            return list;
        }
    }
    if fallback_message.trim().is_empty() {
        Vec::new()
    } else {
        vec![Diagnostic::message(fallback_message)]
    }
}

/// Build the `POST /api/v1/configs/render` payload from wizard state.
pub fn build_render_body(
    form: &WizardForm,
    catalog: &[CatalogAddon],
    selected_package: Option<&PackageView>,
) -> RenderBody {
    let distribution = if form.distribution == "k3s" {
        "k3s"
    } else {
        "kubeadm"
    };

    let mut sets = Vec::new();
    if form.registry_choice != "none" {
        sets.push(format!(
            "registry.kind={}",
            toml_literal(&Value::String(form.registry_choice.clone()))
        ));
        if form.registry_choice == "external" && !form.external_registry_address.is_empty() {
            sets.push(format!(
                "registry.address={}",
                toml_literal(&Value::String(form.external_registry_address.clone()))
            ));
        }
    }

    let mut packages = Vec::new();
    if form.package_mode == "existing" {
        if let Some(pkg) = selected_package {
            packages.push(pkg.source.clone());
        }
    } else if form.package_mode == "uri" {
        let trimmed = form.package_uri.trim();
        if !trimmed.is_empty() {
            packages.push(trimmed.to_string());
        }
    }

    let mut addons = Vec::new();
    let mut addon_values = Vec::new();
    for entry in catalog {
        let Some(selection) = form.addons.get(&entry.name) else {
            continue;
        };
        addons.push(entry.name.clone());
        let mut flat = Vec::new();
        flatten_addon_values("", &selection.values, &mut flat);
        for assignment in flat {
            addon_values.push(format!("{}.{}", entry.name, assignment));
        }
    }

    let nodes: Vec<NodeBody> = form.nodes.iter().map(node_body).collect();
    let ssh = Some(ssh_body(form));

    // k3s only supports `flannel` or `none`; clamp stale values carried over from kubeadm.
    let cni_value = if distribution == "k3s" && form.cni != "flannel" && form.cni != "none" {
        "flannel"
    } else {
        form.cni.as_str()
    };

    let name_trimmed = form.name.trim();

    RenderBody {
        name: (!name_trimmed.is_empty()).then(|| name_trimmed.to_string()),
        kubernetes: (!form.kubernetes_version.is_empty()).then(|| form.kubernetes_version.clone()),
        distribution: Some(distribution.to_string()),
        runtime: Some(form.runtime.clone()),
        cni: (!cni_value.is_empty()).then(|| cni_value.to_string()),
        pod_cidr: (!form.pod_cidr.is_empty()).then(|| form.pod_cidr.clone()),
        service_cidr: (!form.service_cidr.is_empty()).then(|| form.service_cidr.clone()),
        dns_domain: (!form.dns_domain.is_empty()).then(|| form.dns_domain.clone()),
        vip: (form.ha_mode != "none" && !form.vip.is_empty()).then(|| form.vip.clone()),
        ha_mode: (form.ha_mode != "none" && !form.ha_mode.is_empty()).then(|| form.ha_mode.clone()),
        // `global` is the default; backend validation only accepts `zone = "cn"`.
        zone: (form.zone == "cn").then(|| "cn".to_string()),
        packages,
        offline: None,
        addons,
        addon_values,
        sets,
        node_name: None,
        ssh,
        nodes,
    }
}

fn node_body(row: &NodeRow) -> NodeBody {
    NodeBody {
        name: (!row.name.is_empty()).then(|| row.name.clone()),
        address: row.address.clone(),
        role: Some(row.role.as_str().to_string()),
        internal_address: (!row.internal_address.is_empty()).then(|| row.internal_address.clone()),
        user: (!row.user.is_empty()).then(|| row.user.clone()),
        port: port_or_none(&row.port),
        labels: parse_labels(&row.labels),
    }
}

fn ssh_body(form: &WizardForm) -> SshBody {
    let mut body = SshBody {
        user: (!form.ssh_user.is_empty()).then(|| form.ssh_user.clone()),
        port: port_or_none(&form.ssh_port),
        key: None,
        key_passphrase_env: None,
        password_env: None,
        password_file: None,
        r#become: Some(form.r#become),
        become_password_env: None,
        known_hosts: (!form.known_hosts.is_empty()).then(|| form.known_hosts.clone()),
    };
    match form.auth_method.as_str() {
        "password-env" => {
            let v = form.password_env.trim();
            if !v.is_empty() {
                body.password_env = Some(v.to_string());
            }
        }
        "password-file" => {
            let v = form.password_file.trim();
            if !v.is_empty() {
                body.password_file = Some(v.to_string());
            }
        }
        _ => {
            let key = form.key_path.trim();
            if !key.is_empty() {
                body.key = Some(key.to_string());
                let pass = form.key_passphrase_env.trim();
                if !pass.is_empty() {
                    body.key_passphrase_env = Some(pass.to_string());
                }
            }
        }
    }
    if form.r#become {
        let bp = form.become_password_env.trim();
        if !bp.is_empty() {
            body.become_password_env = Some(bp.to_string());
        }
    }
    body
}

/// Build a single-node `POST /api/v1/nodes/probe` request using row overrides over global SSH.
pub fn probe_request_for(row: &NodeRow, form: &WizardForm) -> ProbeBody {
    let user = if !row.user.is_empty() {
        Some(row.user.clone())
    } else if !form.ssh_user.is_empty() {
        Some(form.ssh_user.clone())
    } else {
        None
    };
    let port = port_or_none(&row.port).or_else(|| port_or_none(&form.ssh_port));
    ProbeBody {
        address: row.address.clone(),
        user,
        port,
        key: (form.auth_method == "key" && !form.key_path.is_empty())
            .then(|| form.key_path.clone()),
        key_passphrase_env: (form.auth_method == "key" && !form.key_passphrase_env.is_empty())
            .then(|| form.key_passphrase_env.clone()),
        password_env: (form.auth_method == "password-env" && !form.password_env.is_empty())
            .then(|| form.password_env.clone()),
        password_file: (form.auth_method == "password-file" && !form.password_file.is_empty())
            .then(|| form.password_file.clone()),
        r#become: Some(form.r#become),
        become_password_env: (form.r#become && !form.become_password_env.is_empty())
            .then(|| form.become_password_env.clone()),
        known_hosts: (!form.known_hosts.is_empty()).then(|| form.known_hosts.clone()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wizard::model::{build_node_row, empty_form, AddonSelection};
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

    #[test]
    fn build_render_body_maps_ha_zone_k3s_and_nodes() {
        let mut form = complete_form();
        form.ha_mode = "kube-vip".to_string();
        form.vip = "192.168.10.100".to_string();
        form.zone = "global".to_string();
        let body = build_render_body(&form, &[], None);
        assert_eq!(body.name.as_deref(), Some("prod"));
        assert_eq!(body.kubernetes.as_deref(), Some("1.33.1"));
        assert_eq!(body.distribution.as_deref(), Some("kubeadm"));
        assert_eq!(body.cni.as_deref(), Some("calico"));
        assert_eq!(body.pod_cidr.as_deref(), Some("10.233.64.0/18"));
        assert_eq!(body.ha_mode.as_deref(), Some("kube-vip"));
        assert_eq!(body.vip.as_deref(), Some("192.168.10.100"));
        assert_eq!(body.zone, None);
        assert_eq!(body.nodes.len(), 2);
        assert_eq!(body.nodes[0].role.as_deref(), Some("control-plane"));
        assert_eq!(
            body.ssh.as_ref().and_then(|s| s.key.as_deref()),
            Some("/root/.ssh/id_ed25519")
        );

        let mut no_ha = complete_form();
        no_ha.ha_mode = "none".to_string();
        no_ha.vip = "192.168.10.100".to_string();
        no_ha.zone = "cn".to_string();
        let body = build_render_body(&no_ha, &[], None);
        assert_eq!(body.ha_mode, None);
        assert_eq!(body.vip, None);
        assert_eq!(body.zone.as_deref(), Some("cn"));

        let mut k3s = complete_form();
        k3s.distribution = "k3s".to_string();
        k3s.cni = "calico".to_string();
        assert_eq!(
            build_render_body(&k3s, &[], None).cni.as_deref(),
            Some("flannel")
        );
    }

    #[test]
    fn build_render_body_maps_addons_registry_packages_and_ssh_variants() {
        let mut form = complete_form();
        form.registry_choice = "external".to_string();
        form.external_registry_address = "https://registry.example.com:5000".to_string();
        form.package_mode = "existing".to_string();
        form.package_id = Some("pkg-1".to_string());
        form.addons.insert(
            "metrics-server".to_string(),
            AddonSelection {
                name: "metrics-server".to_string(),
                values: json!({ "replicas": 3 }),
            },
        );
        form.addons.insert(
            "ingress-nginx".to_string(),
            AddonSelection {
                name: "ingress-nginx".to_string(),
                values: json!({ "controller": { "replicas": 2 } }),
            },
        );
        let catalog = ["metrics-server", "ingress-nginx"]
            .into_iter()
            .map(|name| CatalogAddon {
                name: name.to_string(),
                version: "1".to_string(),
                title: None,
                description: String::new(),
                category: "x".to_string(),
                icon: None,
                namespace: "x".to_string(),
                requires: vec![],
                conflicts: vec![],
                values_schema: json!({}),
                origin: "builtin".to_string(),
            })
            .collect::<Vec<_>>();
        let pkg = PackageView {
            id: "pkg-1".to_string(),
            source: "file:///media/usb/base.tar.zst".to_string(),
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
        };

        let body = build_render_body(&form, &catalog, Some(&pkg));
        assert_eq!(body.addons, vec!["metrics-server", "ingress-nginx"]);
        assert_eq!(
            body.addon_values,
            vec![
                "metrics-server.replicas=3",
                "ingress-nginx.controller.replicas=2"
            ]
        );
        assert_eq!(
            body.sets,
            vec![
                "registry.kind=\"external\"",
                "registry.address=\"https://registry.example.com:5000\"",
            ]
        );
        assert_eq!(body.packages, vec!["file:///media/usb/base.tar.zst"]);

        let mut env_form = complete_form();
        env_form.auth_method = "password-env".to_string();
        env_form.password_env = "KURIN_SSH_PASSWORD".to_string();
        let env_ssh = build_render_body(&env_form, &[], None).ssh.unwrap();
        assert_eq!(env_ssh.password_env.as_deref(), Some("KURIN_SSH_PASSWORD"));
        assert_eq!(env_ssh.key, None);

        let mut file_form = complete_form();
        file_form.auth_method = "password-file".to_string();
        file_form.password_file = "/etc/kurin/pass".to_string();
        let file_ssh = build_render_body(&file_form, &[], None).ssh.unwrap();
        assert_eq!(file_ssh.password_file.as_deref(), Some("/etc/kurin/pass"));
        assert_eq!(file_ssh.password_env, None);
    }

    #[test]
    fn parse_labels_roles_ports_and_probe_override() {
        let labels = parse_labels("zone=a, env=prod;bad =empty key=");
        assert_eq!(labels.get("zone").map(String::as_str), Some("a"));
        assert_eq!(labels.get("env").map(String::as_str), Some("prod"));
        assert_eq!(labels.len(), 2);

        assert_eq!(
            parse_role_to_form("controlplane"),
            NodeRoleForm::ControlPlane
        );
        assert_eq!(parse_role_to_form("cp"), NodeRoleForm::ControlPlane);
        assert_eq!(parse_role_to_form("lb"), NodeRoleForm::Lb);
        assert_eq!(parse_role_to_form("registry"), NodeRoleForm::Registry);
        assert_eq!(parse_role_to_form("worker"), NodeRoleForm::Worker);

        assert_eq!(port_or_none("22"), Some(22));
        assert_eq!(port_or_none(""), None);
        assert_eq!(port_or_none("70000"), None);
        assert_eq!(port_or_none("0"), None);

        let mut form = complete_form();
        form.nodes[0].user = "ops".to_string();
        form.nodes[0].port = "2222".to_string();
        let probe = probe_request_for(&form.nodes[0], &form);
        assert_eq!(probe.user.as_deref(), Some("ops"));
        assert_eq!(probe.port, Some(2222));
        assert_eq!(probe.key.as_deref(), Some("/root/.ssh/id_ed25519"));
    }

    #[test]
    fn parse_diagnostics_decodes_envelope_and_falls_back() {
        let diags = parse_diagnostics(
            &json!([{ "message": "bad cidr", "help": "use /16", "labels": [] }]),
            "fallback",
        );
        assert_eq!(diags.len(), 1);
        assert_eq!(diags[0].message, "bad cidr");
        assert_eq!(diags[0].help.as_deref(), Some("use /16"));

        let fallback = parse_diagnostics(&json!([]), "validation error");
        assert_eq!(fallback.len(), 1);
        assert_eq!(fallback[0].message, "validation error");
    }
}
