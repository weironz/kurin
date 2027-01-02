//! `kurin config sync`: align a local cluster TOML file with the live
//! Kubernetes cluster state using `toml_edit` (preserving comments, SSH
//! credentials, addons, registry and key order).

use std::path::PathBuf;
use std::sync::Arc;

use kurin_components::live::{inspect_live, sync_toml_with_live, SyncSummary};
use kurin_core::executor::SessionPool;
use kurin_core::local::write_local_file;
use miette::Result;

use crate::output::OutputOpts;

/// Parameters for `kurin config sync`.
#[derive(Debug, Clone)]
pub struct SyncOptions {
    pub file: PathBuf,
    pub kubeconfig: Option<PathBuf>,
    pub dry_run: bool,
}

/// Probe the live cluster (preferring `--kubeconfig`, else SSH from `file`)
/// and rewrite `file` to match observed version and nodes.
pub async fn config_sync(opts: &SyncOptions, out: OutputOpts) -> Result<SyncSummary> {
    let existing = std::fs::read_to_string(&opts.file)
        .map_err(|e| miette::miette!("read config {}: {e}", opts.file.display()))?;
    let api: Arc<dyn kurin_kube::ClusterApi> = if let Some(kc) = &opts.kubeconfig {
        kurin_kube::connect_kubeconfig_file(kc).await?
    } else {
        let spec = kurin_config::parse_str(&opts.file, &existing)?;
        let secrets = spec.resolve_secrets()?;
        let pool: Arc<dyn SessionPool> =
            Arc::new(kurin_ssh::SshSessionPool::from_cluster(&spec, &secrets)?);
        let anchors: Vec<String> = spec.control_plane().map(|n| n.name.clone()).collect();
        let mut log = |msg: &str| eprintln!("{msg}");
        let connected = kurin_kube::connect(
            &pool,
            &anchors,
            spec.distribution.into(),
            None,
            anchors.len() >= 2,
            &mut log,
        )
        .await?;
        connected.api
    };

    let live = inspect_live(api.as_ref()).await?;
    let (synced, summary) = sync_toml_with_live(&existing, &live)?;

    if summary.changed && !opts.dry_run {
        write_local_file(&opts.file, synced.as_bytes(), 0o600)?;
    }

    if out.json_enabled() {
        println!(
            "{}",
            serde_json::to_string_pretty(&summary).map_err(|e| miette::miette!("{e}"))?
        );
    } else if !summary.changed {
        eprintln!(
            "[sync] {} is already aligned with live cluster",
            opts.file.display()
        );
    } else {
        if let (Some(from), Some(to)) = (&summary.version_from, &summary.version_to) {
            eprintln!("[sync] kubernetes version: {from} -> {to}");
        }
        if !summary.nodes_added.is_empty() {
            eprintln!("[sync] nodes added: {}", summary.nodes_added.join(", "));
        }
        if !summary.nodes_removed.is_empty() {
            eprintln!("[sync] nodes removed: {}", summary.nodes_removed.join(", "));
        }
        if !summary.nodes_updated.is_empty() {
            eprintln!("[sync] nodes updated: {}", summary.nodes_updated.join(", "));
        }
        if opts.dry_run {
            eprintln!("[sync] dry-run: {} was not modified", opts.file.display());
        } else {
            eprintln!("[sync] updated {}", opts.file.display());
        }
    }

    Ok(summary)
}
