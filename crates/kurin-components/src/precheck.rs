//! `kurin precheck`: read-only host audit before `create cluster`.
//!
//! The checks are facts-based: they ride the discover script (same SSH
//! session, one read-only round trip per node) and `run` renders the
//! retained `check` lines — one row per (node, check) with `ok` /
//! `warn` / `fail`. `fail` means "create cluster will break here";
//! `warn` means "works, but you should know". Exit code is 2 when any
//! check fails.
//!
//! Design notes:
//! - One `exec` per node, one shell script, tab-separated output: N
//!   nodes cost N round trips, not N × checks.
//! - Probe list mirrors the failure modes actually seen in kurin's e2e
//!   runs (swap on, br_netfilter missing, port 6443 held by a stale
//!   apiserver, disk too small for images, clock skew breaking TLS).
//! - Anything kurin itself will fix during `prepare` (sysctl values,
//!   kernel modules that are merely not loaded) is reported as `ok`
//!   with the current value, and only fails when it *cannot* be fixed.

use std::fmt::Write as _;
use std::sync::Arc;

use kurin_config::{BecomeMode, Cluster, Node, NodeRole};
use miette::Result;

use kurin_core::executor::SessionPool;

/// One probe outcome.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    Ok,
    Warn,
    Fail,
}

impl Level {
    fn parse(s: &str) -> Level {
        match s {
            "ok" => Level::Ok,
            "warn" => Level::Warn,
            _ => Level::Fail,
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Level::Ok => "ok",
            Level::Warn => "warn",
            Level::Fail => "FAIL",
        }
    }
}

/// One row of the report.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Check {
    pub node: String,
    pub name: String,
    pub level: Level,
    pub detail: String,
}

/// Full report; `failed` gates the exit code.
#[derive(Debug, Clone, Default)]
pub struct PrecheckReport {
    pub checks: Vec<Check>,
}

impl PrecheckReport {
    pub fn failures(&self) -> usize {
        self.checks
            .iter()
            .filter(|c| c.level == Level::Fail)
            .count()
    }
    pub fn warnings(&self) -> usize {
        self.checks
            .iter()
            .filter(|c| c.level == Level::Warn)
            .count()
    }
    pub fn ok(&self) -> bool {
        self.failures() == 0
    }
}

/// Probe every node in the config concurrently. The checks ride the
/// discover script (one round trip per node: facts + checks); this
/// renders the retained `check` lines. `Check { name, level, detail }`
/// rows and their JSON shape are the frozen WP-00 contract.
pub async fn run(cluster: &Cluster, pool: &Arc<dyn SessionPool>) -> Result<PrecheckReport> {
    let outputs = crate::discover::run_script_all(cluster, pool).await?;
    let mut report = PrecheckReport::default();
    for output in outputs {
        for line in output.out.stdout.lines() {
            let mut parts = line.splitn(4, '\t');
            if parts.next() != Some("check") {
                continue; // fact lines belong to discover
            }
            let (Some(name), Some(level), Some(detail)) =
                (parts.next(), parts.next(), parts.next())
            else {
                continue;
            };
            report.checks.push(Check {
                node: output.node.name.clone(),
                name: name.to_string(),
                level: Level::parse(level),
                detail: detail.trim().to_string(),
            });
        }
        // A node that produced no checks at all: the probe itself is
        // the failure (defensive — the script ends in `true`).
        if output.out.stdout.trim().is_empty() {
            report.checks.push(Check {
                node: output.node.name.clone(),
                name: "probe".into(),
                level: Level::Fail,
                detail: format!("probe script failed: {}", output.out.stderr.trim()),
            });
        }
    }
    Ok(report)
}

/// Ports a node must keep free, by role.
fn required_ports(node: &Node) -> Vec<u16> {
    match node.role {
        NodeRole::ControlPlane => vec![6443, 2379, 2380, 10250, 10257, 10259],
        NodeRole::Lb => vec![6443, 8404],
        _ => vec![10250, 30000],
    }
}

/// The checks half of the discover script. Lines go through `emit`,
/// which the discover prologue defines to print the `check` prefix —
/// `precheck::run` parses exactly those lines back out. The check rows
/// (names, levels, details) are the frozen precheck output; only the
/// transport changed.
///
/// Values that `prepare` will set anyway (sysctl, kernel modules that
/// exist but are not loaded) report `ok`; only unfixable conditions
/// fail.
pub(crate) fn checks_script(cluster: &Cluster, node: &Node) -> String {
    let ports: Vec<String> = required_ports(node).iter().map(u16::to_string).collect();
    let mut s = String::new();
    // -- privileges -------------------------------------------------------
    // The script runs as the login user (unprivileged), so `sudo -n true`
    // here exercises exactly the path kurin's become wrapping will take.
    // CAN_ROOT records whether `prepare` can act on this node at all and
    // feeds the sysctl check below.
    if node.ssh.user == "root" {
        s.push_str(
            r#"emit sudo ok "running as root"
CAN_ROOT=1
"#,
        );
    } else {
        match node.ssh.r#become {
            BecomeMode::None => {
                s.push_str(
                    r#"emit sudo fail "ssh user is not root and become is disabled"
CAN_ROOT=0
"#,
                );
            }
            BecomeMode::Auto | BecomeMode::Sudo => {
                if node.ssh.become_password.is_some() {
                    s.push_str(
                        r#"if sudo -n true 2>/dev/null; then emit sudo ok "passwordless sudo"
else emit sudo ok "sudo with configured password"; fi
CAN_ROOT=1
"#,
                    );
                } else {
                    s.push_str(
                        r#"if sudo -n true 2>/dev/null; then emit sudo ok "passwordless sudo"; CAN_ROOT=1
else emit sudo fail "ssh user is not root and sudo needs a password: grant passwordless sudo or set [ssh] become-password"; CAN_ROOT=0; fi
"#,
                    );
                }
            }
        }
    }
    // -- OS ---------------------------------------------------------------
    // The id is lowercased before the case list: openEuler writes
    // `ID="openEuler"` and a POSIX `case` is case-sensitive.
    s.push_str(
        r#"if [ -r /etc/os-release ]; then
  . /etc/os-release
  osid=$(printf '%s' "${ID:-}" | tr '[:upper:]' '[:lower:]')
  case "$osid" in
    ubuntu|debian|rocky|centos|rhel|fedora|almalinux|openeuler|kylin|opensuse*|sles) emit os ok "${PRETTY_NAME:-$ID}" ;;
    *) emit os warn "untested distribution: ${PRETTY_NAME:-$ID}" ;;
  esac
else emit os warn "/etc/os-release missing (cannot identify distribution)"; fi
"#,
    );
    // -- swap -------------------------------------------------------------
    s.push_str(
        r#"sw=$(awk '/^SwapTotal:/{print $2}' /proc/meminfo)
if [ "${sw:-0}" -eq 0 ]; then emit swap ok "off"
else emit swap fail "swap enabled (SwapTotal=${sw}kB): kubectl/kubelet misbehave under swap"; fi
"#,
    );
    // -- kernel modules (loaded OR available) -----------------------------
    s.push_str(
        r#"for m in overlay br_netfilter nf_conntrack; do
  if grep -q "^$m " /proc/modules || [ -d "/sys/module/$m" ]; then emit "module:$m" ok "loaded"
  elif modprobe -n -q "$m" 2>/dev/null; then emit "module:$m" ok "available (kurin loads it)"
  else emit "module:$m" fail "not available: modprobe -n $m fails"; fi
done
"#,
    );
    // -- sysctls (kurin sets these; the bridge key only exists once
    // br_netfilter is loaded, which `prepare` does — so a missing file is
    // fine when the module is loadable, and fails only when it is not).
    // A sudo-capable login sets them through become even though the probe
    // itself cannot write /proc/sys.
    s.push_str(
        r#"for k in net.ipv4.ip_forward net.bridge.bridge-nf-call-iptables; do
  f="/proc/sys/$(echo "$k" | tr '.' '/')"
  if [ -w "$f" ]; then emit "sysctl:$k" ok "current=$(cat "$f" 2>/dev/null || echo '?') (settable)"
  elif [ "$CAN_ROOT" = 1 ] && [ -e "$f" ]; then
    emit "sysctl:$k" ok "current=$(cat "$f" 2>/dev/null || echo '?') (settable via sudo)"
  elif [ ! -e "$f" ] && modprobe -n -q br_netfilter 2>/dev/null; then
    emit "sysctl:$k" ok "absent until br_netfilter loads (kurin loads it)"
  else emit "sysctl:$k" fail "not writable: $f (kernel module or sysctl namespace missing)"; fi
done
"#,
    );
    // -- ports ------------------------------------------------------------
    let port_list = ports.join(" ");
    let _ = write!(
        s,
        r#"for p in {port_list}; do
  if ss -lntH 2>/dev/null | awk '{{print $4}}' | grep -qE "[:.]$p$"; then
    emit "port:$p" fail "already in use"
  else emit "port:$p" ok "free"; fi
done
"#
    );
    // -- resources --------------------------------------------------------
    s.push_str(
        r#"mem=$(awk '/^MemTotal:/{print int($2/1024)}' /proc/meminfo)
if [ "${mem:-0}" -ge 1700 ]; then emit memory ok "${mem}MiB"
elif [ "${mem:-0}" -ge 1000 ]; then emit memory warn "${mem}MiB (control plane wants >=1700MiB)"
else emit memory fail "${mem}MiB < 1000MiB"; fi
cpus=$(nproc 2>/dev/null || echo 1)
if [ "$cpus" -ge 2 ]; then emit cpu ok "$cpus cores"; else emit cpu warn "$cpus core (control plane wants >=2)"; fi
free_kb=$(df -Pk / | awk 'NR==2{print $4}')
if [ "${free_kb:-0}" -ge 10485760 ]; then emit disk ok "$((free_kb/1048576))GiB free on /"
elif [ "${free_kb:-0}" -ge 5242880 ]; then emit disk warn "$((free_kb/1048576))GiB free on / (images need ~5GiB+)"
else emit disk fail "$((free_kb/1048576))GiB free on /"; fi
"#,
    );
    // -- clock ------------------------------------------------------------
    s.push_str(
        r#"if command -v timedatectl >/dev/null 2>&1; then
  sync=$(timedatectl show -p NTPSynchronized --value 2>/dev/null || echo unknown)
  case "$sync" in
    yes) emit clock ok "NTP synchronized" ;;
    no) emit clock warn "NTP not synchronized (TLS handshakes may fail)" ;;
    *) emit clock ok "cannot query NTP state" ;;
  esac
elif pgrep -x chronyd >/dev/null 2>&1 || pgrep -x ntpd >/dev/null 2>&1; then emit clock ok "ntp daemon running"
else emit clock warn "no time sync daemon detected"; fi
"#,
    );
    // -- SELinux ----------------------------------------------------------
    s.push_str(
        r#"if [ -r /sys/fs/selinux/enforce ]; then
  e=$(cat /sys/fs/selinux/enforce)
  if [ "$e" = 0 ]; then emit selinux ok "disabled/permissive"
  else emit selinux warn "SELinux enforcing (kubelet works, but CNI mounts often need permissive)"; fi
else emit selinux ok "not present"; fi
"#,
    );
    // -- container runtime socket (informational) -------------------------
    s.push_str(
        r#"if [ -S /run/containerd/containerd.sock ]; then emit runtime ok "containerd already installed"
elif [ -S /var/run/crio/crio.sock ]; then emit runtime ok "crio already installed"
else emit runtime ok "no runtime yet (kurin installs containerd)"; fi
"#,
    );
    // -- hostname resolution ---------------------------------------------
    s.push_str(
        r#"h=$(hostname 2>/dev/null || echo "")
if [ -z "$h" ]; then emit hostname warn "empty hostname"
else
  ip=$(getent hosts "$h" 2>/dev/null | awk '{print $1}' | head -1)
  case "${ip:-}" in
    "") emit hostname warn "$h does not resolve" ;;
    127.*) emit hostname warn "$h resolves to loopback ($ip)" ;;
    *) emit hostname ok "$h -> $ip" ;;
  esac
fi
"#,
    );
    // -- end --------------------------------------------------------------
    let _ = cluster;
    s
}

/// Human-readable table.
pub fn render(report: &PrecheckReport) {
    let mut out = String::new();
    for c in &report.checks {
        let _ = writeln!(
            out,
            "{:<5} {:<16} {:<28} {}",
            c.level.label(),
            c.node,
            c.name,
            c.detail
        );
    }
    print!("{out}");
    if report.ok() {
        println!(
            "precheck: {} checks passed{}",
            report.checks.len(),
            if report.warnings() > 0 {
                format!(", {} warning(s)", report.warnings())
            } else {
                String::new()
            }
        );
    } else {
        println!(
            "precheck: {} FAILED, {} warning(s) — fix the failures before `kurin create cluster`",
            report.failures(),
            report.warnings()
        );
    }
}

/// One JSON object per check, then a summary line (same stream shape as
/// `create --json`).
pub fn render_json(report: &PrecheckReport) {
    for c in &report.checks {
        println!(
            "{}",
            serde_json::json!({
                "type": "precheck",
                "node": c.node,
                "check": c.name,
                "status": c.level.label().to_lowercase(),
                "detail": c.detail,
            })
        );
    }
    println!(
        "{}",
        serde_json::json!({
            "type": "precheck-done",
            "checks": report.checks.len(),
            "failed": report.failures(),
            "warned": report.warnings(),
        })
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use kurin_config::parse_str;

    fn cluster() -> Cluster {
        let toml = r#"
version = "v1alpha1"
name = "pc"
[kubernetes]
version = "1.33.1"
[network]
pod-cidr = "10.233.64.0/18"
service-cidr = "10.233.0.0/18"
[ha]
mode = "kurin-lb"
vip = "192.168.10.99"
[ssh]
user = "root"
[ssh.auth]
method = "password"
password = "x"
[nodes.m1]
address = "192.168.10.11"
role = "control-plane"
[nodes.m2]
address = "192.168.10.14"
role = "control-plane"
[nodes.w1]
address = "192.168.10.12"
role = "worker"
[nodes.lb1]
address = "192.168.10.13"
role = "lb"
"#;
        parse_str(std::path::Path::new("test.toml"), toml).expect("config parses")
    }

    /// Same shape as [`cluster`] but with configurable [ssh] settings, so
    /// the sudo probe can be generated for every become combination.
    fn cluster_ssh(ssh: &str) -> Cluster {
        let toml = format!(
            r#"
version = "v1alpha1"
name = "pc"
[kubernetes]
version = "1.33.1"
[network]
pod-cidr = "10.233.64.0/18"
service-cidr = "10.233.0.0/18"
[ssh]
{ssh}
[ssh.auth]
method = "password"
password = "fake-not-real"
[nodes.m1]
address = "192.168.10.11"
role = "control-plane"
"#
        );
        parse_str(std::path::Path::new("test.toml"), &toml).expect("config parses")
    }

    fn first_script(c: &Cluster) -> String {
        checks_script(c, &c.nodes[0])
    }

    #[test]
    fn root_login_reports_running_as_root_without_probing_sudo() {
        let s = first_script(&cluster_ssh("user = \"root\""));
        assert!(s.contains(r#"emit sudo ok "running as root""#), "{s}");
        assert!(!s.contains("sudo -n true"), "{s}");
        assert!(s.contains("CAN_ROOT=1"), "{s}");
    }

    #[test]
    fn become_none_fails_actionably_for_non_root() {
        let s = first_script(&cluster_ssh("user = \"ubuntu\"\nbecome = \"none\""));
        assert!(
            s.contains(r#"emit sudo fail "ssh user is not root and become is disabled""#),
            "{s}"
        );
        assert!(!s.contains("sudo -n true"), "{s}");
        assert!(s.contains("CAN_ROOT=0"), "{s}");
    }

    #[test]
    fn sudo_auto_probes_passwordless_and_fails_actionably() {
        let s = first_script(&cluster_ssh("user = \"ubuntu\""));
        assert!(s.contains("sudo -n true"), "{s}");
        assert!(s.contains(r#"emit sudo ok "passwordless sudo""#), "{s}");
        assert!(
            s.contains("grant passwordless sudo or set [ssh] become-password"),
            "{s}"
        );
    }

    #[test]
    fn configured_password_reports_ok_without_probing() {
        // Obvious fake value (R8).
        let s = first_script(&cluster_ssh(
            "user = \"ubuntu\"\nbecome-password = \"fake-sudo-pass\"",
        ));
        assert!(
            s.contains(r#"emit sudo ok "sudo with configured password""#),
            "{s}"
        );
        assert!(s.contains("CAN_ROOT=1"), "{s}");
    }

    #[test]
    fn kernel_modules_check_includes_nf_conntrack() {
        let s = first_script(&cluster_ssh("user = \"root\""));
        assert!(
            s.contains("for m in overlay br_netfilter nf_conntrack; do"),
            "{s}"
        );
        assert!(s.contains(r#"[ -d "/sys/module/$m" ]"#), "{s}");
        assert!(s.contains("available (kurin loads it)"), "{s}");
    }

    #[test]
    fn sysctl_check_gates_on_can_root_for_non_root_logins() {
        // The sysctl wording is runtime-driven by CAN_ROOT: the branch
        // must exist so a sudo-capable login reports "settable via sudo"
        // instead of a bogus "not writable" failure.
        let s = first_script(&cluster_ssh("user = \"ubuntu\""));
        assert!(s.contains("[ \"$CAN_ROOT\" = 1 ] && [ -e \"$f\" ]"), "{s}");
        assert!(s.contains("(settable via sudo)"), "{s}");
        // Root keeps the direct `-w` fast path first.
        assert!(s.contains("(settable)"), "{s}");
    }

    #[test]
    fn os_check_covers_the_wp74_matrix_case_insensitively() {
        let s = first_script(&cluster_ssh("user = \"root\""));
        // the case list covers the WP-74 matrix, including the two ids
        // the raw comparison used to miss (openEuler's capital E, kylin)
        let case_line = s
            .lines()
            .find(|l| l.contains("ubuntu|debian"))
            .expect("os case list line");
        for id in [
            "ubuntu|debian",
            "rocky|centos|rhel|fedora|almalinux",
            "openeuler|kylin",
        ] {
            assert!(case_line.contains(id), "missing {id}: {case_line}");
        }
        // …and the comparison runs through `tr`, so openEuler's
        // `ID="openEuler"` classifies instead of tripping the case
        // sensitivity of POSIX `case`.
        assert!(s.contains("tr '[:upper:]' '[:lower:]'"), "{s}");
    }

    #[test]
    fn control_plane_probes_include_apiserver_and_etcd_ports() {
        let c = cluster();
        let cp = c
            .nodes
            .iter()
            .find(|n| n.role == NodeRole::ControlPlane)
            .expect("cp");
        let s = checks_script(&c, cp);
        for p in ["6443", "2379", "2380", "10257", "10259"] {
            assert!(s.contains(p), "missing port {p}");
        }
        assert!(s.contains("emit swap"));
        assert!(s.contains("emit disk"));
    }

    #[test]
    fn worker_probes_skip_etcd_and_include_kubelet_port() {
        let c = cluster();
        let w = c
            .nodes
            .iter()
            .find(|n| n.role == NodeRole::Worker)
            .expect("worker");
        let s = checks_script(&c, w);
        assert!(s.contains("10250"));
        assert!(!s.contains("2379"));
    }

    #[test]
    fn level_parsing_and_labels_round_trip() {
        assert_eq!(Level::parse("ok"), Level::Ok);
        assert_eq!(Level::parse("warn"), Level::Warn);
        assert_eq!(Level::parse("anything-else"), Level::Fail);
        assert_eq!(Level::Fail.label(), "FAIL");
    }

    #[test]
    fn report_counts_gate_on_failures_only() {
        let report = PrecheckReport {
            checks: vec![
                Check {
                    node: "n".into(),
                    name: "swap".into(),
                    level: Level::Ok,
                    detail: "off".into(),
                },
                Check {
                    node: "n".into(),
                    name: "clock".into(),
                    level: Level::Warn,
                    detail: "n/a".into(),
                },
            ],
        };
        assert!(report.ok());
        assert_eq!(report.warnings(), 1);
        let mut failed = report.clone();
        failed.checks[0].level = Level::Fail;
        assert!(!failed.ok());
        assert_eq!(failed.failures(), 1);
    }
}
