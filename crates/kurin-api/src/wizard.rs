//! Wizard config rendering, validation, bulk node parsing and probing DTOs.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::error::Diagnostic;

/// `POST /api/v1/configs/render` request body.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct RenderBody {
    pub name: Option<String>,
    pub kubernetes: Option<String>,
    pub distribution: Option<String>,
    pub runtime: Option<String>,
    pub cni: Option<String>,
    pub pod_cidr: Option<String>,
    pub service_cidr: Option<String>,
    pub dns_domain: Option<String>,
    pub vip: Option<String>,
    pub ha_mode: Option<String>,
    pub zone: Option<String>,
    pub packages: Vec<String>,
    pub offline: Option<String>,
    pub addons: Vec<String>,
    pub addon_values: Vec<String>,
    pub sets: Vec<String>,
    pub node_name: Option<String>,
    pub ssh: Option<SshBody>,
    pub nodes: Vec<NodeBody>,
}

/// Cluster-wide SSH settings of [`RenderBody`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SshBody {
    pub user: Option<String>,
    pub port: Option<u16>,
    pub key: Option<String>,
    pub key_passphrase_env: Option<String>,
    pub password_env: Option<String>,
    pub password_file: Option<String>,
    pub r#become: Option<bool>,
    pub become_password_env: Option<String>,
    pub known_hosts: Option<String>,
}

/// One node entry of [`RenderBody`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct NodeBody {
    pub name: Option<String>,
    pub address: String,
    pub role: Option<String>,
    pub internal_address: Option<String>,
    pub user: Option<String>,
    pub port: Option<u16>,
    pub labels: BTreeMap<String, String>,
}

/// `POST /api/v1/configs/render` response body.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RenderedConfig {
    pub toml: String,
    pub valid: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub diagnostics: Vec<Diagnostic>,
}

/// `POST /api/v1/configs/validate` request body.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ValidateBody {
    pub toml: String,
}

/// `POST /api/v1/configs/validate` success response body.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ValidResponse {
    pub valid: bool,
}

/// `POST /api/v1/nodes/parse` request body.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ParseNodesBody {
    pub input: String,
    /// Names already in use (avoid collisions when assigning names).
    pub existing: Vec<String>,
}

/// One parsed node row in [`ParsedNodes`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParsedNode {
    pub name: String,
    pub address: String,
    pub role: String,
}

/// `POST /api/v1/nodes/parse` response body.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParsedNodes {
    pub nodes: Vec<ParsedNode>,
}

/// `POST /api/v1/nodes/probe` request body.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProbeBody {
    pub address: String,
    #[serde(default)]
    pub user: Option<String>,
    #[serde(default)]
    pub port: Option<u16>,
    #[serde(default)]
    pub key: Option<String>,
    #[serde(default)]
    pub key_passphrase_env: Option<String>,
    #[serde(default)]
    pub password_env: Option<String>,
    #[serde(default)]
    pub password_file: Option<String>,
    #[serde(default)]
    pub r#become: Option<bool>,
    #[serde(default)]
    pub become_password_env: Option<String>,
    #[serde(default)]
    pub known_hosts: Option<String>,
}

/// Discovered host facts returned by `POST /api/v1/nodes/probe`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct ProbeFacts {
    pub arch: String,
    pub os: String,
    pub os_version: String,
    pub kernel: String,
    pub cgroup_v2: bool,
    pub init_systemd: bool,
    pub cpus: u32,
    pub mem_mib: u64,
    pub disk_free_mib: BTreeMap<String, u64>,
    pub hostname: String,
    pub user: String,
    pub is_root: bool,
    pub sudo: String,
    pub tcp_forwarding: Option<bool>,
    pub curl: Option<bool>,
    pub existing_install: String,
}

/// `POST /api/v1/nodes/probe` response body.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProbeResponse {
    pub facts: ProbeFacts,
}
