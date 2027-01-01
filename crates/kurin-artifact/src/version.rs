//! Compile-time version table: the single source of truth for artifact
//! pinning. Anything not in this table is not installable by this build.
//!
//! [`ARTIFACT_SHA256`] carries the sha256 of every pinned artifact for
//! linux/amd64 and linux/arm64, collected by `scripts/collect-checksums.sh`
//! from upstream checksum sources (kubernetes/crictl/calico rows refreshed
//! 2027-01-01 for the 1.38.0 bump, the rest on 2026-10-25):
//!
//! - kubeadm/kubelet/kubectl: `dl.k8s.io/.../<binary>.sha256` files
//! - containerd/runc/crictl/cni-plugins: GitHub release checksum assets
//!   (`*.sha256sum` / `*.sha256` next to the artifact; verified byte-for-byte
//!   against the downloaded artifacts)
//! - calico: no upstream sum for the tag-pinned operator manifest, so the
//!   immutable file itself is hashed (arch-independent, `arch = "all"`)
//! - kube-vip / pause: shipped as container images, so the sha256 is the
//!   per-arch manifest digest taken from the registry's multi-arch index
//!   (ghcr.io / registry.k8s.io)

pub const KUBERNETES_VERSION: &str = "1.38.0";
pub const K3S_VERSION: &str = "1.37.1+k3s1";
pub const CONTAINERD_VERSION: &str = "2.1.4";
pub const RUNC_VERSION: &str = "1.3.2";
pub const CRICTL_VERSION: &str = "1.38.0";
pub const CNI_PLUGINS_VERSION: &str = "1.7.1";
pub const CALICO_VERSION: &str = "v3.33.1";
pub const KUBE_VIP_VERSION: &str = "v0.8.8";
pub const PAUSE_IMAGE: &str = "registry.k8s.io/pause:3.10.2";

/// One row of the checksum table: an artifact exactly as kurin downloads it.
///
/// `arch` is `"amd64"` / `"arm64"` for per-arch artifacts, `"all"` for
/// arch-independent ones (the calico manifest). For image artifacts
/// (`*-image`) the `sha256` is the per-arch OCI manifest digest, not a file
/// hash; pin with `image@sha256:<digest>` at pull time.
pub struct ArtifactSha256 {
    pub name: &'static str,
    pub version: &'static str,
    pub arch: &'static str,
    pub sha256: &'static str,
}

/// sha256 of every installable artifact, keyed by `(name, arch)`.
/// URLs are derived from the version consts by the `*_url` constructors below.
pub const ARTIFACT_SHA256: &[ArtifactSha256] = &[
    // kubernetes 1.38.0 — dl.k8s.io/release/v1.38.0/bin/linux/<arch>/<bin>.sha256
    ArtifactSha256 {
        name: "kubeadm",
        version: KUBERNETES_VERSION,
        arch: "amd64",
        sha256: "a2d3d94a17bd3006efc729e37c48489fdadb25d2f52d4e942e4fa251fb487b12",
    },
    ArtifactSha256 {
        name: "kubeadm",
        version: KUBERNETES_VERSION,
        arch: "arm64",
        sha256: "e556f49fbdc74d06f816f74d661497ebc06e35595f20e2ea9d488cffd32e096d",
    },
    ArtifactSha256 {
        name: "kubelet",
        version: KUBERNETES_VERSION,
        arch: "amd64",
        sha256: "5d0162dbabbb0bb933e77032e488ed1f96b7276f9d52d5e1d0d6034d31ab5c44",
    },
    ArtifactSha256 {
        name: "kubelet",
        version: KUBERNETES_VERSION,
        arch: "arm64",
        sha256: "14397fa5aa1eacb6575a890dedad0c55ec3d6da0906f78d058f0916071a32608",
    },
    ArtifactSha256 {
        name: "kubectl",
        version: KUBERNETES_VERSION,
        arch: "amd64",
        sha256: "1926169e7cc6b4db41157ea544fb523ef2bf610602d2685839e5628fea9c6cdd",
    },
    ArtifactSha256 {
        name: "kubectl",
        version: KUBERNETES_VERSION,
        arch: "arm64",
        sha256: "221b7e17e75568a6b65f8c73e8c2db5392784c0083328b83e9c80e603817eee0",
    },
    // containerd 2.1.4 — release asset containerd-2.1.4-linux-<arch>.tar.gz.sha256sum
    ArtifactSha256 {
        name: "containerd",
        version: CONTAINERD_VERSION,
        arch: "amd64",
        sha256: "316d510a0428276d931023f72c09fdff1a6ba81d6cc36f31805fea6a3c88f515",
    },
    ArtifactSha256 {
        name: "containerd",
        version: CONTAINERD_VERSION,
        arch: "arm64",
        sha256: "846d13bc2bf1c01ae2f20d13beb9b3a1e50b52c86e955b4ac7d658f5847f2b0e",
    },
    // runc 1.3.2 — release asset runc.sha256sum
    ArtifactSha256 {
        name: "runc",
        version: RUNC_VERSION,
        arch: "amd64",
        sha256: "e7a8e30bd6d248f494aae9163521ff4eb112a30602ac56ada0871e3531269c2d",
    },
    ArtifactSha256 {
        name: "runc",
        version: RUNC_VERSION,
        arch: "arm64",
        sha256: "06fbccb4528ecd490f3f333d6dcf22c876bd72a024813a0c0a46312121f4c5fd",
    },
    // crictl 1.38.0 — release asset crictl-v1.38.0-linux-<arch>.tar.gz.sha256
    ArtifactSha256 {
        name: "crictl",
        version: CRICTL_VERSION,
        arch: "amd64",
        sha256: "0c88573bc61e6af0093ccd65297532d22955456a4cdd953454e32eb0c6be40a9",
    },
    ArtifactSha256 {
        name: "crictl",
        version: CRICTL_VERSION,
        arch: "arm64",
        sha256: "7466d61c9963da916b51a737e359eec68fc5f02a496bda9114cf39a2ab7b2a30",
    },
    // cni-plugins 1.7.1 — release asset cni-plugins-linux-<arch>-v1.7.1.tgz.sha256
    ArtifactSha256 {
        name: "cni-plugins",
        version: CNI_PLUGINS_VERSION,
        arch: "amd64",
        sha256: "1a28a0506bfe5bcdc981caf1a49eeab7e72da8321f1119b7be85f22621013098",
    },
    ArtifactSha256 {
        name: "cni-plugins",
        version: CNI_PLUGINS_VERSION,
        arch: "arm64",
        sha256: "119fcb508d1ac2149e49a550752f9cd64d023a1d70e189b59c476e4d2bf7c497",
    },
    // calico v3.33.1 — sha256 of the tag-pinned tigera-operator.yaml
    ArtifactSha256 {
        name: "calico-manifest",
        version: CALICO_VERSION,
        arch: "all",
        sha256: "45b60c303e2f00c94bf742fe198a83c435157cd7be3e064cae153afae6d54694",
    },
    // kube-vip v0.8.8 — per-arch manifest digest from the ghcr.io index
    ArtifactSha256 {
        name: "kube-vip-image",
        version: KUBE_VIP_VERSION,
        arch: "amd64",
        sha256: "5a2d3e8f8a96de429707308673549585bf2db984d1449e1107b4f6ab7129707f",
    },
    ArtifactSha256 {
        name: "kube-vip-image",
        version: KUBE_VIP_VERSION,
        arch: "arm64",
        sha256: "092558748b7187f6ff6bcb49fd2568aa7314f739d7d47ead5107ebfd9ad1f410",
    },
    // pause 3.10.2 — per-arch manifest digest from the registry.k8s.io index
    ArtifactSha256 {
        name: "pause-image",
        version: "3.10.2",
        arch: "amd64",
        sha256: "f548e0e8e3dc1896ca956272154dde3314e8cc4fde0a57577ee9fa1c63f5baf4",
    },
    ArtifactSha256 {
        name: "pause-image",
        version: "3.10.2",
        arch: "arm64",
        sha256: "f548e0e8e3dc1896ca956272154dde3314e8cc4fde0a57577ee9fa1c63f5baf4",
    },
];

/// Component versions actually used, printed after install and by
/// `create config --print-versions`.
pub fn component_versions() -> Vec<(&'static str, &'static str)> {
    vec![
        ("kubernetes", KUBERNETES_VERSION),
        ("containerd", CONTAINERD_VERSION),
        ("runc", RUNC_VERSION),
        ("crictl", CRICTL_VERSION),
        ("cni-plugins", CNI_PLUGINS_VERSION),
        ("calico", CALICO_VERSION),
        ("kube-vip", KUBE_VIP_VERSION),
    ]
}

/// URL of a kubernetes binary (`kubeadm` / `kubelet` / `kubectl`).
pub fn kubernetes_bin_url(binary: &str, arch: &str) -> String {
    format!("https://dl.k8s.io/release/v{KUBERNETES_VERSION}/bin/linux/{arch}/{binary}")
}

pub fn containerd_url(arch: &str) -> String {
    format!(
        "https://github.com/containerd/containerd/releases/download/v{CONTAINERD_VERSION}/containerd-{CONTAINERD_VERSION}-linux-{arch}.tar.gz"
    )
}

pub fn runc_url(arch: &str) -> String {
    format!("https://github.com/opencontainers/runc/releases/download/v{RUNC_VERSION}/runc.{arch}")
}

pub fn crictl_url(arch: &str) -> String {
    format!(
        "https://github.com/kubernetes-sigs/cri-tools/releases/download/v{CRICTL_VERSION}/crictl-v{CRICTL_VERSION}-linux-{arch}.tar.gz"
    )
}

pub fn cni_plugins_url(arch: &str) -> String {
    format!(
        "https://github.com/containernetworking/plugins/releases/download/v{CNI_PLUGINS_VERSION}/cni-plugins-linux-{arch}-v{CNI_PLUGINS_VERSION}.tgz"
    )
}

/// The tigera-operator manifest applied by the cni stage.
pub fn calico_manifest_url() -> String {
    format!(
        "https://raw.githubusercontent.com/projectcalico/calico/{CALICO_VERSION}/manifests/tigera-operator.yaml"
    )
}

/// kube-vip container image (it ships no release binaries).
pub fn kube_vip_image() -> String {
    format!("ghcr.io/kube-vip/kube-vip:{KUBE_VIP_VERSION}")
}

/// URL an [`ARTIFACT_SHA256`] row resolves to, i.e. where the installer
/// downloads that artifact from. Returns `None` for unknown name/arch pairs.
pub fn artifact_url(name: &str, arch: &str) -> Option<String> {
    Some(match (name, arch) {
        ("kubeadm" | "kubelet" | "kubectl", a) => kubernetes_bin_url(name, a),
        ("containerd", a) => containerd_url(a),
        ("runc", a) => runc_url(a),
        ("crictl", a) => crictl_url(a),
        ("cni-plugins", a) => cni_plugins_url(a),
        ("calico-manifest", _) => calico_manifest_url(),
        ("kube-vip-image", _) => kube_vip_image(),
        ("pause-image", _) => PAUSE_IMAGE.to_string(),
        _ => return None,
    })
}
