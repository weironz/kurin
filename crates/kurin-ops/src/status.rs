//! `kurin status`: probe the cluster and print the structured report.

use std::path::Path;
use std::sync::Arc;

use kurin_config::Cluster;
use kurin_core::executor::SessionPool;
use miette::{IntoDiagnostic, Result};

use crate::output::{OpSession, OutputOpts};
use crate::{StatusOpts, StatusReport};

/// Probe the cluster via a direct kubeconfig file (zero SSH) and print the report.
pub(crate) async fn status_from_kubeconfig(
    kubeconfig_path: &Path,
    spec: Option<&Cluster>,
    out: OutputOpts,
) -> Result<StatusReport> {
    let api = kurin_kube::connect_kubeconfig_file(kubeconfig_path).await?;
    let distribution = spec.map(|s| s.distribution);
    let cp_hint = spec.map(|s| s.control_plane().count());
    let report =
        kurin_components::status::collect_with_api(api.as_ref(), distribution, cp_hint).await?;
    if out.json_enabled() {
        println!(
            "{}",
            serde_json::to_string_pretty(&report).into_diagnostic()?
        );
    } else {
        if let (Some(spec), Some(observed)) = (spec, report.observed_version.as_deref()) {
            let live_norm = kurin_components::live::normalize_k8s_version(observed);
            let cfg_norm = spec.kubernetes_version.to_string();
            if live_norm != cfg_norm {
                eprintln!(
                    "[drift] configured kubernetes {cfg_norm} != observed {observed} \
                     (run `kurin config sync` to align)"
                );
            }
        }
        kurin_components::status::render(&report);
    }
    Ok(report)
}

/// Probe the cluster and print the report (JSON or the human table).
pub(crate) async fn status(
    spec: &Cluster,
    opts: StatusOpts,
    out: OutputOpts,
) -> Result<StatusReport> {
    let run = crate::ephemeral_run(spec)?;
    let secrets = spec.resolve_secrets()?;
    crate::register_resolved_secrets(&run, &secrets);
    let pool: Arc<dyn SessionPool> =
        Arc::new(kurin_ssh::SshSessionPool::from_cluster(spec, &secrets)?);
    let session = OpSession::start(&run, out, true)?;
    session.register_cluster(spec);
    session.begin("status", &spec.name, "");
    let result = async {
        let report = kurin_components::status::collect(spec, &pool, opts).await?;
        if out.json_enabled() {
            // The struct is the contract: serialize it directly so the field
            // set cannot drift from the type.
            println!(
                "{}",
                serde_json::to_string_pretty(&report).into_diagnostic()?
            );
        } else {
            kurin_components::status::render(&report);
        }
        Ok(report)
    }
    .await;
    session.finish(&result);
    result
}
