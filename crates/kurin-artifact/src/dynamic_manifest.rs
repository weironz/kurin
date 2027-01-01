//! Dynamic artifact manifest for cross-version flows (`add nodes`, `upgrade`).
//!
//! The embedded manifest pins one Kubernetes release. A cluster running any
//! other release needs a manifest whose Kubernetes binaries *and* control-plane
//! images follow the cluster's version:
//!
//! - binaries: re-pinned from dl.k8s.io's signed `.sha256` endpoints, so the
//!   later download is a SHA-trust transfer rather than a blind fetch;
//! - control-plane images: the exact list (apiserver/controller-manager/
//!   scheduler/proxy/etcd/coredns/pause) comes from the *target* `kubeadm
//!   config images list`, run locally from the already-verified kubeadm
//!   binary. Only a Linux host of the target's CPU arch can run it, so
//!   anywhere else (a cross-arch build, a Windows/macOS control machine) the
//!   same list is derived from the release's kubeadm `constants.go` upstream.
//!   Either way each image's multi-arch index digest is then fetched with an
//!   anonymous registry HEAD (`docker-content-digest`), zone-rewritten when
//!   the CN mirror zone is active.
//!
//! kubeadm itself only upgrades one minor version at a time; the same policy
//! is enforced here before any network work happens.

use std::process::Command;

use miette::Result;
use semver::Version;

use crate::artifact::{Arch, ArtifactManifest, ArtifactStore};

/// Kubernetes binaries re-pinned to the target release.
const KUBE_BINS: [&str; 3] = ["kubeadm", "kubelet", "kubectl"];

/// Manifest artifact names that back kubeadm's control-plane images.
pub const CONTROL_PLANE_IMAGES: [&str; 7] = [
    "kube-apiserver",
    "kube-controller-manager",
    "kube-scheduler",
    "kube-proxy",
    "etcd",
    "coredns",
    "pause",
];

/// Manifest sha256 keys that a control-plane image pin covers. The pinned
/// value is the multi-arch OCI index digest, identical for both targets.
const IMAGE_TARGETS: [&str; 2] = ["linux-amd64", "linux-arm64"];

const REGISTRY_ACCEPT: &str = "Accept: application/vnd.oci.image.index.v1+json, application/vnd.docker.distribution.manifest.list.v2+json, application/vnd.oci.image.manifest.v1+json, application/vnd.docker.distribution.manifest.v2+json";

/// The bundle manifest re-pinned to `target`.
///
/// Compatibility entry point: without an observed cluster version there is
/// nothing to compare minors against, so `target` doubles as the current
/// version (used by `add nodes`, where the cluster already runs `target`).
pub async fn k8s_manifest_for(
    target: &Version,
    arch: Arch,
    zone: crate::zone::Zone,
) -> Result<ArtifactManifest> {
    k8s_manifest_for_from(target, target, arch, zone).await
}

/// The bundle manifest re-pinned to `target` for every architecture in
/// `arches` — and only those. Used by an online `create cluster` and by
/// `package create base`: the control-plane image list is resolved once
/// (it is architecture-independent), while each architecture's binaries get
/// their own dl.k8s.io `.sha256` pin.
///
/// No local kubeadm is required: the image list is the target's own
/// `kubeadm config images list` when this Linux host can run that binary,
/// and the release's kubeadm `constants.go` otherwise (see
/// [`resolve_control_plane_images`]).
pub async fn k8s_manifest_for_arches(
    target: &Version,
    arches: &[Arch],
    zone: crate::zone::Zone,
) -> Result<ArtifactManifest> {
    if arches.is_empty() {
        return Err(miette::miette!(
            "no node architectures to resolve Kubernetes v{target} for"
        ));
    }
    let mut manifest = ArtifactManifest::embedded()?;
    reset_kubernetes_binaries(&mut manifest, target)?;
    for arch in arches {
        if missing_binary_pin(&manifest, &format!("linux-{}", arch.as_str())).is_some() {
            add_kubernetes_binary_pins(&mut manifest, target, *arch).await?;
        }
    }

    // The target's kubeadm runs only on a Linux host of the same arch. A host
    // outside `arches` gets pinned for that probe only — and dropped again
    // below. Nothing else needs that pin, so when it cannot be fetched the
    // probe is merely skipped.
    let host = Arch::host().ok().filter(|host| runs_kubeadm_locally(*host));
    let probe_only = host.filter(|host| !arches.contains(host));
    let probe = match probe_only {
        Some(host) => match add_kubernetes_binary_pins(&mut manifest, target, host).await {
            Ok(()) => Some(host),
            Err(reason) => {
                eprintln!("[manifest] warn: {reason}; skipping the local kubeadm probe");
                None
            }
        },
        None => host,
    };
    let images =
        resolve_control_plane_images(&manifest, target, probe.unwrap_or(arches[0]), zone).await?;
    if let Some(host) = probe_only {
        drop_kubernetes_binary_pins(&mut manifest, host);
    }
    pin_control_plane_images(&mut manifest, &images, zone).await?;

    for arch in arches {
        let key = format!("linux-{}", arch.as_str());
        if let Some(name) = missing_binary_pin(&manifest, &key) {
            return Err(miette::miette!(
                "dynamic manifest for v{target} lacks the {name} pin for {key}"
            ));
        }
    }
    Ok(manifest)
}

/// The bundle manifest re-pinned from `current` to `target`, enforcing
/// kubeadm's one-minor-at-a-time upgrade policy.
pub async fn k8s_manifest_for_from(
    current: &Version,
    target: &Version,
    arch: Arch,
    zone: crate::zone::Zone,
) -> Result<ArtifactManifest> {
    check_minor_hop(current, target)?;

    let mut manifest = ArtifactManifest::embedded()?;
    pin_kubernetes_binaries(&mut manifest, target, arch).await?;

    let images = resolve_control_plane_images(&manifest, target, arch, zone).await?;
    pin_control_plane_images(&mut manifest, &images, zone).await?;
    Ok(manifest)
}

/// kubeadm upgrades at most one minor at a time, and never downgrades.
fn check_minor_hop(current: &Version, target: &Version) -> Result<()> {
    if target.major != current.major {
        return Err(miette::miette!(
            "unsupported Kubernetes version change {current} -> {target}: major version must not change"
        ));
    }
    if target.minor < current.minor {
        return Err(miette::miette!(
            "refusing to downgrade Kubernetes {current} -> {target}: kubeadm does not support downgrades"
        ));
    }
    if target.minor > current.minor + 1 {
        return Err(miette::miette!(
            "unsupported Kubernetes upgrade {current} -> {target}: kubeadm upgrades at most one minor at a time \
             (target minor must be at most {})",
            current.minor + 1
        ));
    }
    Ok(())
}

/// Re-pin kubeadm/kubelet/kubectl to `target` using dl.k8s.io's own
/// `.sha256` endpoints (signed HTTPS, so the hash is a trust transfer).
async fn pin_kubernetes_binaries(
    manifest: &mut ArtifactManifest,
    target: &Version,
    arch: Arch,
) -> Result<()> {
    reset_kubernetes_binaries(manifest, target)?;
    add_kubernetes_binary_pins(manifest, target, arch).await
}

/// Start the Kubernetes binaries over at `target`: their version moves and
/// every embedded pin is dropped, so only the architectures pinned
/// afterwards stay covered.
fn reset_kubernetes_binaries(manifest: &mut ArtifactManifest, target: &Version) -> Result<()> {
    for entry in kube_binary_entries(manifest) {
        entry.version = target.to_string();
        entry.sha256.clear();
    }
    Ok(())
}

/// Add one architecture's binary pins to an already target-pinned
/// manifest, without clearing the other architectures.
async fn add_kubernetes_binary_pins(
    manifest: &mut ArtifactManifest,
    target: &Version,
    arch: Arch,
) -> Result<()> {
    for name in KUBE_BINS {
        let sha = fetch_binary_sha(target, arch, name).await?;
        let entry = manifest
            .artifacts
            .iter_mut()
            .find(|e| e.name == name)
            .ok_or_else(|| miette::miette!("embedded manifest has no `{name}` entry"))?;
        entry.version = target.to_string();
        entry.sha256.insert(format!("linux-{}", arch.as_str()), sha);
    }
    Ok(())
}

/// Drop one architecture's Kubernetes binary pins: the host pin that only
/// served a local kubeadm probe leaves nothing behind in the manifest.
fn drop_kubernetes_binary_pins(manifest: &mut ArtifactManifest, arch: Arch) {
    let key = format!("linux-{}", arch.as_str());
    for entry in kube_binary_entries(manifest) {
        entry.sha256.remove(&key);
    }
}

/// The first Kubernetes binary without a pin for `key` (`linux-amd64`).
fn missing_binary_pin(manifest: &ArtifactManifest, key: &str) -> Option<&'static str> {
    KUBE_BINS.iter().copied().find(|name| {
        !manifest
            .get(name)
            .is_some_and(|entry| entry.sha256.contains_key(key))
    })
}

fn kube_binary_entries(
    manifest: &mut ArtifactManifest,
) -> impl Iterator<Item = &mut crate::artifact::ArtifactEntry> {
    manifest
        .artifacts
        .iter_mut()
        .filter(|entry| KUBE_BINS.contains(&entry.name.as_str()))
}

/// Fetch and validate one dl.k8s.io `.sha256` pin.
async fn fetch_binary_sha(target: &Version, arch: Arch, name: &str) -> Result<String> {
    let sha_url = format!(
        "https://dl.k8s.io/release/v{target}/bin/linux/{}/{name}.sha256",
        arch.as_str()
    );
    let resp = fetch_text(&sha_url)
        .await
        .map_err(|e| miette::miette!("fetch {sha_url}: {e}"))?;
    let sha = resp.trim().to_string();
    if sha.len() != 64 || !sha.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err(miette::miette!(
            "sha256 endpoint returned garbage for {name} v{target}: {sha:.80}"
        ));
    }
    Ok(sha)
}

/// Fetch the target kubeadm from the artifact store (checksum-verified
/// against the pin installed by [`pin_kubernetes_binaries`]) and make it
/// executable locally so its image list can be queried. Executing it is
/// another matter: see [`runs_kubeadm_locally`].
async fn fetch_kubeadm(
    manifest: &ArtifactManifest,
    target: &Version,
    arch: Arch,
    zone: crate::zone::Zone,
) -> Result<std::path::PathBuf> {
    let store = ArtifactStore::open_default()?;
    let spec = manifest.spec("kubeadm", arch)?;
    debug_assert_eq!(&spec.version, &target.to_string());
    let path = store.fetch(&spec, zone).await?;
    // The execute bit is a Unix mode; other hosts never run the binary.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = std::fs::metadata(&path)
            .map_err(|e| miette::miette!("stat {}: {e}", path.display()))?
            .permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&path, perms)
            .map_err(|e| miette::miette!("chmod {}: {e}", path.display()))?;
    }
    Ok(path)
}

/// Run `<kubeadm> config images list --kubernetes-version v<target>`.
/// kubeadm answers from its compiled-in constants, no cluster required.
async fn kubeadm_images_list(kubeadm: std::path::PathBuf, target: Version) -> Result<String> {
    tokio::task::spawn_blocking(move || -> Result<String> {
        let out = Command::new(&kubeadm)
            .args([
                "config",
                "images",
                "list",
                "--kubernetes-version",
                &format!("v{target}"),
            ])
            .output()
            .map_err(|e| {
                miette::miette!(
                    "run {} config images list on this host: {e}\n\
                     (the target kubeadm must be runnable locally: same CPU architecture)",
                    kubeadm.display()
                )
            })?;
        if !out.status.success() {
            return Err(miette::miette!(
                "kubeadm config images list failed: {}",
                String::from_utf8_lossy(&out.stderr)
                    .lines()
                    .last()
                    .unwrap_or("")
                    .trim()
            ));
        }
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    })
    .await
    .map_err(|e| miette::miette!("kubeadm image-list task failed: {e}"))?
}

/// One control-plane image as printed by kubeadm.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ImageRef {
    /// Manifest artifact name (e.g. `kube-apiserver`, `coredns`).
    name: String,
    /// `registry/repo`, no tag (e.g. `registry.k8s.io/coredns/coredns`).
    repository: String,
    /// Tag exactly as printed (`v1.34.1`, `3.5.21-0`, `3.10`).
    tag: String,
}

impl ImageRef {
    /// Full `registry/repo:tag` reference.
    fn reference(&self) -> String {
        format!("{}:{}", self.repository, self.tag)
    }

    /// Manifest version: the tag without a leading `v`.
    fn version(&self) -> String {
        self.tag.trim_start_matches('v').to_string()
    }
}

/// Map an image repository to its manifest artifact name. The last path
/// segment decides (`registry.k8s.io/coredns/coredns` -> `coredns`).
fn artifact_name_for(repository: &str) -> Option<&'static str> {
    let last = repository.rsplit('/').next().unwrap_or(repository);
    CONTROL_PLANE_IMAGES.iter().copied().find(|n| *n == last)
}

/// Parse `kubeadm config images list` output. Blank lines, comments and
/// images that are not part of the control-plane set are ignored; the first
/// occurrence of each name wins.
fn parse_kubeadm_images(stdout: &str) -> Vec<ImageRef> {
    let mut out: Vec<ImageRef> = Vec::new();
    for line in stdout.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((repository, tag)) = line.rsplit_once(':') else {
            continue;
        };
        if repository.is_empty() || tag.is_empty() || tag.contains('/') {
            continue;
        }
        let Some(name) = artifact_name_for(repository) else {
            continue;
        };
        if out.iter().any(|i| i.name == name) {
            continue;
        }
        out.push(ImageRef {
            name: name.to_string(),
            repository: repository.to_string(),
            tag: tag.to_string(),
        });
    }
    out
}

/// Names required by kubeadm that the listing did not contain.
fn missing_images(images: &[ImageRef]) -> Vec<&'static str> {
    CONTROL_PLANE_IMAGES
        .iter()
        .copied()
        .filter(|name| !images.iter().any(|i| i.name == *name))
        .collect()
}

/// The control-plane images kubeadm pulls for `target`: the exact list
/// (apiserver, controller-manager, scheduler, proxy, etcd, coredns, pause).
///
/// The authoritative source comes first: the target release's own kubeadm,
/// fetched and checksum-verified, answers `config images list` from its
/// compiled-in constants — but only a Linux host of the same arch can run it
/// ([`runs_kubeadm_locally`]). Anywhere else, or when that local run fails,
/// the same constants are read from the release's `constants.go` upstream,
/// with the reason on stderr.
async fn resolve_control_plane_images(
    manifest: &ArtifactManifest,
    target: &Version,
    arch: Arch,
    zone: crate::zone::Zone,
) -> Result<Vec<ImageRef>> {
    let local = if runs_kubeadm_locally(arch) {
        eprintln!("[manifest] resolving control-plane images for v{target} via kubeadm ...");
        local_kubeadm_images(manifest, target, arch, zone)
            .await
            .map_err(|reason| format!("warn: {reason}"))
    } else {
        Err(no_local_kubeadm_reason(arch))
    };
    let images = match local {
        Ok(images) => images,
        Err(reason) => {
            eprintln!("[manifest] {reason}");
            eprintln!(
                "[manifest] resolving control-plane images for v{target} from the upstream kubeadm constants"
            );
            resolve_control_plane_images_upstream(target).await?
        }
    };
    let missing = missing_images(&images);
    if !missing.is_empty() {
        return Err(miette::miette!(
            "kubeadm v{target} did not list expected control-plane image(s): {}",
            missing.join(", ")
        ));
    }
    Ok(images)
}

/// True when this host can execute the `arch` kubeadm: it is a Linux ELF
/// binary, and only a matching CPU arch can run it.
fn runs_kubeadm_locally(arch: Arch) -> bool {
    cfg!(target_os = "linux") && Arch::host().ok() == Some(arch)
}

/// Why the target's kubeadm cannot run on this host.
fn no_local_kubeadm_reason(arch: Arch) -> String {
    if !cfg!(target_os = "linux") {
        return "local kubeadm execution needs a Linux host".to_string();
    }
    match Arch::host().ok() {
        Some(host) => format!("this {host} host cannot run the {arch} kubeadm"),
        None => format!(
            "this {} host cannot run the {arch} kubeadm",
            std::env::consts::ARCH
        ),
    }
}

/// `kubeadm config images list` from the target's verified kubeadm, run on
/// this host. Only meaningful when [`runs_kubeadm_locally`] holds.
async fn local_kubeadm_images(
    manifest: &ArtifactManifest,
    target: &Version,
    arch: Arch,
    zone: crate::zone::Zone,
) -> Result<Vec<ImageRef>> {
    let kubeadm = fetch_kubeadm(manifest, target, arch, zone).await?;
    let listing = kubeadm_images_list(kubeadm, target.clone()).await?;
    Ok(parse_kubeadm_images(&listing))
}

/// The control-plane image list from the target release's kubeadm
/// `constants.go`: the source its compiled-in `config images list` answers
/// from. Plain HTTPS, so no local binary is needed and any host OS or arch
/// can do it.
async fn resolve_control_plane_images_upstream(target: &Version) -> Result<Vec<ImageRef>> {
    let url = format!(
        "https://raw.githubusercontent.com/kubernetes/kubernetes/v{target}/cmd/kubeadm/app/constants/constants.go"
    );
    let source = fetch_text(&url)
        .await
        .map_err(|e| miette::miette!("fetch {url}: {e}"))?;
    parse_kubeadm_constants(&source, target)
}

/// The control-plane image list as kubeadm composes it for `target` from
/// its `constants.go`: the four Kubernetes images carry the release tag,
/// CoreDNS and pause use their constants as tagged, and etcd follows
/// `EtcdSupportedVersion`.
fn parse_kubeadm_constants(source: &str, target: &Version) -> Result<Vec<ImageRef>> {
    let coredns = go_string_const(source, "CoreDNSVersion").ok_or_else(|| {
        miette::miette!("kubeadm constants.go for v{target} declares no CoreDNSVersion")
    })?;
    let pause = go_string_const(source, "PauseVersion").ok_or_else(|| {
        miette::miette!("kubeadm constants.go for v{target} declares no PauseVersion")
    })?;
    let etcd = etcd_version_for(source, target)?;
    let kubernetes = format!("v{target}");
    let release_images = [
        "kube-apiserver",
        "kube-controller-manager",
        "kube-scheduler",
        "kube-proxy",
    ]
    .map(|name| image(name, &format!("registry.k8s.io/{name}"), &kubernetes));
    let addon_images = [
        image("coredns", "registry.k8s.io/coredns/coredns", coredns),
        image("pause", "registry.k8s.io/pause", pause),
        image("etcd", "registry.k8s.io/etcd", &etcd),
    ];
    Ok(release_images.into_iter().chain(addon_images).collect())
}

fn image(name: &'static str, repository: &str, tag: &str) -> ImageRef {
    ImageRef {
        name: name.to_string(),
        repository: repository.to_string(),
        tag: tag.to_string(),
    }
}

/// kubeadm's `EtcdSupportedVersion` for the target: the `SupportedEtcdVersion`
/// entry for its minor, else the nearest entry when the minor lies outside
/// the map, else `DefaultEtcdVersion` — which kubeadm's `images.go` uses
/// whenever the lookup fails (an empty map, or a minor in a gap between keys).
fn etcd_version_for(source: &str, target: &Version) -> Result<String> {
    let supported = etcd_supported_versions(source, target);
    let get = |key: u8| {
        supported
            .iter()
            .find(|(minor, _)| *minor == key)
            .map(|(_, version)| version.as_str())
    };
    let minors = || supported.iter().map(|(minor, _)| *minor);
    // Go: uint8(kubernetesVersion.Minor()).
    let desired = target.minor as u8;
    let nearest = match (minors().min(), minors().max()) {
        (Some(min), _) if desired < min => get(min),
        (_, Some(max)) if desired > max => get(max),
        _ => None,
    };
    Ok(get(desired)
        .or(nearest)
        .or_else(|| go_string_const(source, "DefaultEtcdVersion"))
        .ok_or_else(|| {
            miette::miette!(
                "kubeadm constants.go for v{target} declares no etcd version for minor {}",
                target.minor
            )
        })?
        .to_string())
}

/// The `(minor, etcd version)` entries of the `SupportedEtcdVersion` map,
/// as far as they resolve statically.
fn etcd_supported_versions(source: &str, target: &Version) -> Vec<(u8, String)> {
    let Some(body) = go_map_body(source, "SupportedEtcdVersion") else {
        return Vec::new();
    };
    body.split(',')
        .filter_map(|entry| {
            let (key, value) = entry.split_once(':')?;
            let value = go_quoted(value.trim())?;
            Some((etcd_minor_key(key.trim(), target)?, value.to_string()))
        })
        .collect()
}

/// A `SupportedEtcdVersion` key as a Kubernetes minor: a number, or the
/// release-relative `getSkewedKubernetesVersion(n)` some release branches
/// use — the release's own minor, which is the target's, plus `n`.
fn etcd_minor_key(key: &str, target: &Version) -> Option<u8> {
    if let Ok(minor) = key.parse() {
        return Some(minor);
    }
    let skew = key
        .split_once("getSkewedKubernetesVersion(")?
        .1
        .split(')')
        .next()?
        .trim()
        .parse::<i64>()
        .ok()?;
    u8::try_from(target.minor as i64 + skew).ok()
}

/// The value of the Go string constant `NAME = "…"`.
fn go_string_const<'a>(source: &'a str, name: &str) -> Option<&'a str> {
    let rest = go_declaration(source, name)?;
    let line = rest.split_once('\n').map_or(rest, |(line, _)| line);
    go_quoted(line.trim_end())
}

/// The entries inside the braces of the Go map literal
/// `NAME = map[…]{"key": "value", …}`.
fn go_map_body<'a>(source: &'a str, name: &str) -> Option<&'a str> {
    let rest = go_declaration(source, name)?;
    let open = rest.find('{')? + 1;
    let mut quoted = false;
    let close = rest[open..].find(|c| match c {
        '"' => {
            quoted = !quoted;
            false
        }
        '}' => !quoted,
        _ => false,
    })? + open;
    Some(&rest[open..close])
}

/// The source after the `=` of the Go declaration `NAME = …`. The
/// declaration must start its line, so the doc comment naming the constant
/// just above it never matches.
fn go_declaration<'a>(source: &'a str, name: &str) -> Option<&'a str> {
    let at = source
        .match_indices(name)
        .find(|(at, found)| {
            let line_start = source[..*at].rfind('\n').map_or(0, |i| i + 1);
            let rest = &source[*at + found.len()..];
            source[line_start..*at].trim().is_empty() && rest.trim_start().starts_with('=')
        })?
        .0;
    let rest = &source[at + name.len()..];
    Some(rest.split_once('=')?.1.trim_start())
}

/// The contents of a Go string literal `"…"`; escapes are not interpreted,
/// so a value containing one is not accepted.
fn go_quoted(literal: &str) -> Option<&str> {
    let inner = literal.strip_prefix('"')?;
    let value = &inner[..inner.find('"')?];
    (!value.is_empty() && !value.contains('\\')).then_some(value)
}

/// Update each image entry's version and sha256 pins. Returns how many
/// entries actually changed (version or digest) versus the embedded pins.
fn apply_image_pins(
    manifest: &mut ArtifactManifest,
    pinned: &[(ImageRef, String)],
) -> Result<usize> {
    let mut changed = 0;
    for (image, digest) in pinned {
        if digest.len() != 64 || !digest.chars().all(|c| c.is_ascii_hexdigit()) {
            return Err(miette::miette!(
                "invalid digest for {}: `{digest}`",
                image.reference()
            ));
        }
        let entry = manifest
            .artifacts
            .iter_mut()
            .find(|e| e.name == image.name)
            .ok_or_else(|| miette::miette!("embedded manifest has no `{}` entry", image.name))?;
        if entry.kind != crate::artifact::ArtifactKind::Image {
            return Err(miette::miette!(
                "embedded manifest entry `{}` is not an image artifact",
                image.name
            ));
        }
        let version = image.version();
        let differs = entry.version != version
            || entry
                .sha256
                .values()
                .any(|v| v.trim().trim_start_matches("sha256:").to_ascii_lowercase() != *digest);
        entry.version = version;
        if entry.sha256.is_empty() {
            for key in IMAGE_TARGETS {
                entry.sha256.insert(key.to_string(), digest.clone());
            }
        } else {
            // The multi-arch index digest is the same for every target.
            for value in entry.sha256.values_mut() {
                *value = digest.clone();
            }
        }
        if differs {
            changed += 1;
        }
    }
    Ok(changed)
}

/// Fetch every control-plane image's multi-arch index digest and update the
/// manifest's image pins.
async fn pin_control_plane_images(
    manifest: &mut ArtifactManifest,
    images: &[ImageRef],
    zone: crate::zone::Zone,
) -> Result<()> {
    let mut pinned = Vec::with_capacity(images.len());
    for image in images {
        let digest = fetch_image_digest(&image.reference(), zone)
            .await
            .map_err(|e| miette::miette!("resolve digest for {}: {e}", image.reference()))?;
        pinned.push((image.clone(), digest));
    }
    let changed = apply_image_pins(manifest, &pinned)?;
    eprintln!(
        "[manifest] {changed}/{} control-plane images differ from the embedded pins",
        images.len()
    );
    Ok(())
}

/// Fetch an image's index digest, preferring the zone-rewritten registry and
/// falling back to the upstream reference when a mirror cannot answer.
async fn fetch_image_digest(reference: &str, zone: crate::zone::Zone) -> Result<String> {
    let rewritten = crate::zone::rewrite_image_ref(reference, zone);
    let mut candidates: Vec<&str> = Vec::with_capacity(2);
    candidates.push(&rewritten);
    if rewritten != reference {
        candidates.push(reference);
    }
    let mut errors: Vec<String> = Vec::new();
    for candidate in candidates {
        match fetch_digest_once(candidate).await {
            Ok(digest) => return Ok(digest),
            Err(e) => errors.push(format!("{candidate}: {e}")),
        }
    }
    Err(miette::miette!(
        "no registry returned a manifest digest ({})",
        errors.join("; ")
    ))
}

async fn fetch_digest_once(reference: &str) -> Result<String> {
    let url = registry_manifest_url(reference)?;
    let task_url = url.clone();
    let headers = tokio::task::spawn_blocking(move || -> std::result::Result<String, String> {
        let out = Command::new("curl")
            .args([
                "-fsSL",
                "--max-time",
                "30",
                "-o",
                "/dev/null",
                "-D",
                "-",
                "-H",
                REGISTRY_ACCEPT,
                &task_url,
            ])
            .output()
            .map_err(|e| format!("run curl: {e}"))?;
        if !out.status.success() {
            let err = String::from_utf8_lossy(&out.stderr);
            return Err(format!(
                "curl exited with {}: {}",
                out.status,
                err.lines().last().unwrap_or("").trim()
            ));
        }
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    })
    .await
    .map_err(|e| miette::miette!("digest request task failed: {e}"))?;
    let dump = headers.map_err(|e| miette::miette!("HEAD {url}: {e}"))?;
    extract_digest(&dump)
        .ok_or_else(|| miette::miette!("HEAD {url}: no docker-content-digest header"))
}

/// `https://<registry>/v2/<repo>/manifests/<tag>` for a `registry/repo:tag`.
fn registry_manifest_url(reference: &str) -> Result<String> {
    let (repository, tag) = split_image_ref(reference)?;
    let (registry, repo) = repository
        .split_once('/')
        .ok_or_else(|| miette::miette!("invalid image reference `{reference}`"))?;
    Ok(format!("https://{registry}/v2/{repo}/manifests/{tag}"))
}

/// `registry.k8s.io/pause:3.10` -> (`registry.k8s.io/pause`, `3.10`).
fn split_image_ref(reference: &str) -> Result<(String, String)> {
    let bad =
        || miette::miette!("invalid image reference `{reference}` (expected registry/repo:tag)");
    let (repository, tag) = reference.rsplit_once(':').ok_or_else(bad)?;
    if repository.is_empty() || tag.is_empty() || tag.contains('/') {
        return Err(bad());
    }
    Ok((repository.to_string(), tag.to_string()))
}

/// Last valid `docker-content-digest` in a header dump (redirect chains
/// produce one header block per hop; the final one wins).
fn extract_digest(headers: &str) -> Option<String> {
    let mut digest = None;
    for line in headers.lines() {
        let line = line.trim_end_matches('\r');
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        if !key.eq_ignore_ascii_case("docker-content-digest") {
            continue;
        }
        let value = value
            .trim()
            .trim_start_matches("sha256:")
            .to_ascii_lowercase();
        if value.len() == 64 && value.chars().all(|c| c.is_ascii_hexdigit()) {
            digest = Some(value);
        }
    }
    digest
}

/// Minimal fetch of a small text resource (checksums arrive over signed
/// HTTPS and are verified as hex by the caller).
async fn fetch_text(url: &str) -> std::result::Result<String, String> {
    let url = url.to_string();
    tokio::task::spawn_blocking(move || -> std::result::Result<String, String> {
        let out = Command::new("curl")
            .args(["-fsSL", "--max-time", "30", &url])
            .output()
            .map_err(|e| format!("run curl: {e}"))?;
        if !out.status.success() {
            return Err(format!("curl exited with {}", out.status));
        }
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    })
    .await
    .map_err(|e| format!("task failed: {e}"))?
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;

    const LIST_FIXTURE: &str = "\
registry.k8s.io/kube-apiserver:v1.34.1
registry.k8s.io/kube-controller-manager:v1.34.1
registry.k8s.io/kube-scheduler:v1.34.1
registry.k8s.io/kube-proxy:v1.34.1
registry.k8s.io/coredns/coredns:v1.12.0
registry.k8s.io/pause:3.10
registry.k8s.io/etcd:3.5.21-0
";

    /// The declarations kubeadm v1.38.0 derives its image list from
    /// (`cmd/kubeadm/app/constants/constants.go`, trimmed to the relevant
    /// part, comments included: they name the constants too).
    const CONSTANTS_V1_38: &str = "\
	// DefaultEtcdVersion indicates the default etcd version that kubeadm uses
	DefaultEtcdVersion = \"3.7.3-0\"

	// CoreDNSImageName specifies the name of the image for CoreDNS add-on
	CoreDNSImageName = \"coredns\"

	// CoreDNSVersion is the version of CoreDNS to be deployed if it is used
	CoreDNSVersion = \"v1.15.0\"

	// PauseVersion indicates the default pause image version for kubeadm
	PauseVersion = \"3.10.2\"

	// SupportedEtcdVersion lists officially supported etcd versions with corresponding
	// Kubernetes releases.
	SupportedEtcdVersion = map[uint8]string{
		35: \"3.7.3-0\",
		36: \"3.7.3-0\",
		37: \"3.7.3-0\",
	}
";

    /// v1.34.1, where the newest minor maps to a different etcd than the
    /// rest: which key wins is observable in the result.
    const CONSTANTS_V1_34: &str = "\
	DefaultEtcdVersion = \"3.6.4-0\"
	CoreDNSVersion = \"v1.12.1\"
	PauseVersion = \"3.10.1\"
	SupportedEtcdVersion = map[uint8]string{
		31: \"3.5.21-0\",
		32: \"3.5.21-0\",
		33: \"3.5.21-0\",
		34: \"3.6.4-0\",
	}
";

    /// v1.35.0, which keys its map by skew from the release's own minor.
    const CONSTANTS_V1_35: &str = "\
	DefaultEtcdVersion = \"3.6.6-0\"
	CoreDNSVersion = \"v1.13.1\"
	PauseVersion = \"3.10.1\"
	SupportedEtcdVersion = map[uint8]string{
		uint8(getSkewedKubernetesVersion(-2).Minor()): \"3.5.24-0\",
		uint8(getSkewedKubernetesVersion(-1).Minor()): \"3.6.6-0\",
		uint8(getSkewedKubernetesVersion(0).Minor()):  \"3.6.6-0\",
	}
";

    /// What the v1.34.1 kubeadm itself prints for `config images list
    /// --kubernetes-version v1.34.1` (captured on Linux).
    const KUBEADM_LIST_V1_34_1: &str = "\
registry.k8s.io/kube-apiserver:v1.34.1
registry.k8s.io/kube-controller-manager:v1.34.1
registry.k8s.io/kube-scheduler:v1.34.1
registry.k8s.io/kube-proxy:v1.34.1
registry.k8s.io/coredns/coredns:v1.12.1
registry.k8s.io/pause:3.10.1
registry.k8s.io/etcd:3.6.4-0
";

    /// The same command on v1.35.0.
    const KUBEADM_LIST_V1_35: &str = "\
registry.k8s.io/kube-apiserver:v1.35.0
registry.k8s.io/kube-controller-manager:v1.35.0
registry.k8s.io/kube-scheduler:v1.35.0
registry.k8s.io/kube-proxy:v1.35.0
registry.k8s.io/coredns/coredns:v1.13.1
registry.k8s.io/pause:3.10.1
registry.k8s.io/etcd:3.6.6-0
";

    /// What the v1.38.0 kubeadm prints for the same command: its own minor
    /// sits past the map's newest key, and the binary lands on that entry.
    const KUBEADM_LIST_V1_38: &str = "\
registry.k8s.io/kube-apiserver:v1.38.0
registry.k8s.io/kube-controller-manager:v1.38.0
registry.k8s.io/kube-scheduler:v1.38.0
registry.k8s.io/kube-proxy:v1.38.0
registry.k8s.io/coredns/coredns:v1.15.0
registry.k8s.io/pause:3.10.2
registry.k8s.io/etcd:3.7.3-0
";

    const DIGEST: &str = "9f2b1e6d0c3a4b5d6e7f8091a2b3c4d5e6f708192a3b4c5d6e7f8091a2b3c4d5";

    fn fixture_images() -> Vec<ImageRef> {
        parse_kubeadm_images(LIST_FIXTURE)
    }

    fn v(x: &str) -> Version {
        Version::parse(x).unwrap()
    }

    #[test]
    fn parses_kubeadm_image_list() {
        let images = fixture_images();
        assert_eq!(images.len(), CONTROL_PLANE_IMAGES.len(), "{images:?}");
        let get = |name: &str| images.iter().find(|i| i.name == name).unwrap();
        assert_eq!(get("kube-apiserver").version(), "1.34.1");
        assert_eq!(get("kube-proxy").repository, "registry.k8s.io/kube-proxy");
        assert_eq!(get("coredns").repository, "registry.k8s.io/coredns/coredns");
        assert_eq!(get("coredns").version(), "1.12.0");
        assert_eq!(get("pause").version(), "3.10");
        assert_eq!(get("pause").reference(), "registry.k8s.io/pause:3.10");
        assert_eq!(get("etcd").version(), "3.5.21-0");
        assert!(missing_images(&images).is_empty());
    }

    #[test]
    fn ignores_noise_and_unknown_images() {
        let listing = format!(
            "\n# a comment\n[pull] WARNING not an image\ndocker.io/library/foo:v9\n{}",
            LIST_FIXTURE
        );
        let images = parse_kubeadm_images(&listing);
        assert_eq!(images.len(), CONTROL_PLANE_IMAGES.len());
        assert!(images.iter().all(|i| i.name != "foo"));
    }

    #[test]
    fn detects_missing_image() {
        let listing = LIST_FIXTURE.replace("registry.k8s.io/etcd:3.5.21-0\n", "");
        let images = parse_kubeadm_images(&listing);
        assert_eq!(missing_images(&images), vec!["etcd"]);
    }

    /// The etcd tag `parse_kubeadm_constants` derives for a target.
    fn etcd_tag(source: &str, target: &str) -> String {
        let images = parse_kubeadm_constants(source, &v(target)).unwrap();
        images
            .iter()
            .find(|i| i.name == "etcd")
            .unwrap()
            .tag
            .clone()
    }

    /// `name -> registry/repo:tag`, the comparable shape of an image list.
    fn by_name(images: &[ImageRef]) -> BTreeMap<&str, String> {
        images
            .iter()
            .map(|i| (i.name.as_str(), i.reference()))
            .collect()
    }

    #[test]
    fn constants_list_every_control_plane_image() {
        let images = parse_kubeadm_constants(CONSTANTS_V1_38, &v("1.38.0")).unwrap();
        assert_eq!(
            by_name(&images),
            BTreeMap::from([
                (
                    "kube-apiserver",
                    "registry.k8s.io/kube-apiserver:v1.38.0".to_string()
                ),
                (
                    "kube-controller-manager",
                    "registry.k8s.io/kube-controller-manager:v1.38.0".to_string(),
                ),
                (
                    "kube-scheduler",
                    "registry.k8s.io/kube-scheduler:v1.38.0".to_string()
                ),
                (
                    "kube-proxy",
                    "registry.k8s.io/kube-proxy:v1.38.0".to_string()
                ),
                (
                    "coredns",
                    "registry.k8s.io/coredns/coredns:v1.15.0".to_string()
                ),
                ("pause", "registry.k8s.io/pause:3.10.2".to_string()),
                ("etcd", "registry.k8s.io/etcd:3.7.3-0".to_string()),
            ])
        );
        assert_eq!(images.len(), CONTROL_PLANE_IMAGES.len());
        assert!(missing_images(&images).is_empty());
        // Shaped exactly like kubeadm's own listing: fed back through the
        // listing parser it yields the same references.
        let listing: String = images
            .iter()
            .map(|i| format!("{}\n", i.reference()))
            .collect();
        assert_eq!(by_name(&parse_kubeadm_images(&listing)), by_name(&images));
    }

    #[test]
    fn constants_reproduce_kubeadms_own_listing() {
        // The upstream fallback and the binary must agree on a release's
        // images, name for name: for a minor the map lists (by number and
        // by skew), and for the release that sits past its newest key.
        for (source, target, listing) in [
            (CONSTANTS_V1_34, "1.34.1", KUBEADM_LIST_V1_34_1),
            (CONSTANTS_V1_35, "1.35.0", KUBEADM_LIST_V1_35),
            (CONSTANTS_V1_38, "1.38.0", KUBEADM_LIST_V1_38),
        ] {
            let derived = parse_kubeadm_constants(source, &v(target)).unwrap();
            assert_eq!(
                by_name(&derived),
                by_name(&parse_kubeadm_images(listing)),
                "v{target}"
            );
        }
    }

    #[test]
    fn constants_pick_the_exact_minor_key() {
        // 34 is v1.34's newest key and 33 the one below it: each is its own.
        assert_eq!(etcd_tag(CONSTANTS_V1_34, "1.34.1"), "3.6.4-0");
        assert_eq!(etcd_tag(CONSTANTS_V1_34, "1.33.7"), "3.5.21-0");
        assert_eq!(etcd_tag(CONSTANTS_V1_38, "1.36.4"), "3.7.3-0");
    }

    #[test]
    fn constants_take_the_newest_entry_above_the_max_key() {
        // v1.38.0's own map stops at 37: the release's minor is one past it.
        assert_eq!(etcd_tag(CONSTANTS_V1_38, "1.38.0"), "3.7.3-0");
        assert_eq!(etcd_tag(CONSTANTS_V1_34, "1.36.0"), "3.6.4-0");
    }

    #[test]
    fn constants_take_the_oldest_entry_below_the_min_key() {
        assert_eq!(etcd_tag(CONSTANTS_V1_34, "1.30.0"), "3.5.21-0");
        assert_eq!(etcd_tag(CONSTANTS_V1_38, "1.34.9"), "3.7.3-0");
    }

    #[test]
    fn constants_require_coredns_and_pause_versions() {
        // The doc comments still name both: only the declarations count.
        let no_coredns = CONSTANTS_V1_38.replace("CoreDNSVersion = \"v1.15.0\"", "");
        let err = parse_kubeadm_constants(&no_coredns, &v("1.38.0")).unwrap_err();
        assert!(err.to_string().contains("CoreDNSVersion"), "{err}");

        let no_pause = CONSTANTS_V1_38.replace("PauseVersion = \"3.10.2\"", "");
        let err = parse_kubeadm_constants(&no_pause, &v("1.38.0")).unwrap_err();
        assert!(err.to_string().contains("PauseVersion"), "{err}");

        // An empty tag is no tag.
        let empty = CONSTANTS_V1_38.replace("\"v1.15.0\"", "\"\"");
        assert!(parse_kubeadm_constants(&empty, &v("1.38.0")).is_err());
    }

    #[test]
    fn constants_fall_back_to_the_default_etcd_version() {
        let source = |map: &str| {
            format!(
                "DefaultEtcdVersion = \"3.6.0-0\"\nCoreDNSVersion = \"v1.12.1\"\n\
                 PauseVersion = \"3.10\"\n{map}"
            )
        };
        let map = |entries: &str| format!("SupportedEtcdVersion = map[uint8]string{{{entries}}}");
        let gapped = map("33: \"3.5.21-0\", 37: \"3.7.3-0\",");

        // An empty map, a minor in a gap between keys (where kubeadm's own
        // lookup errors) and no map at all all end at the default.
        assert_eq!(etcd_tag(&source(&map("")), "1.34.1"), "3.6.0-0");
        assert_eq!(etcd_tag(&source(&gapped), "1.34.1"), "3.6.0-0");
        assert_eq!(etcd_tag(&source(""), "1.34.1"), "3.6.0-0");
        // Outside the map, the nearest entry still wins over the default.
        assert_eq!(etcd_tag(&source(&gapped), "1.38.0"), "3.7.3-0");
        assert_eq!(etcd_tag(&source(&gapped), "1.30.0"), "3.5.21-0");
        // With none of the three there is no etcd version to pin.
        let no_etcd = source(&map("")).replace("DefaultEtcdVersion = \"3.6.0-0\"", "");
        assert!(parse_kubeadm_constants(&no_etcd, &v("1.34.1")).is_err());
    }

    #[test]
    fn constants_resolve_release_relative_keys() {
        // v1.35.0 keys its map by skew from the release's own minor, which
        // is the target's: a release's file is only ever read for it.
        let target = v("1.35.3");
        assert_eq!(etcd_minor_key("36", &target), Some(36));
        assert_eq!(
            etcd_minor_key("uint8(getSkewedKubernetesVersion(0).Minor())", &target),
            Some(35)
        );
        assert_eq!(
            etcd_minor_key("uint8(getSkewedKubernetesVersion(-2).Minor())", &target),
            Some(33)
        );
        assert_eq!(etcd_minor_key("foo().Minor()", &target), None);
        assert_eq!(
            etcd_minor_key("uint8(getSkewedKubernetesVersion(-40).Minor())", &target),
            None
        );

        // A key that resolves to no minor is not an entry, so it does not
        // sway the nearest-end lookup either.
        let mixed = map_with("foo().Minor(): \"9.9.9-0\", 36: \"3.6.2-0\",");
        assert_eq!(etcd_tag(&mixed, "1.40.0"), "3.6.2-0");
    }

    /// A constants file with just this `SupportedEtcdVersion` body.
    fn map_with(entries: &str) -> String {
        format!(
            "DefaultEtcdVersion = \"3.6.0-0\"\nCoreDNSVersion = \"v1.12.1\"\n\
             PauseVersion = \"3.10\"\nSupportedEtcdVersion = map[uint8]string{{{entries}}}"
        )
    }

    #[test]
    fn local_kubeadm_needs_linux_and_a_matching_arch() {
        // This host runs only its own arch's kubeadm, and only on Linux.
        let host = Arch::host().unwrap();
        assert_eq!(runs_kubeadm_locally(host), cfg!(target_os = "linux"));
        assert_eq!(
            runs_kubeadm_locally(Arch::Amd64),
            cfg!(all(target_os = "linux", target_arch = "x86_64"))
        );
        assert_eq!(
            runs_kubeadm_locally(Arch::Arm64),
            cfg!(all(target_os = "linux", target_arch = "aarch64"))
        );
        let reason = no_local_kubeadm_reason(host);
        assert_eq!(reason.contains("Linux host"), !cfg!(target_os = "linux"));
    }

    #[test]
    fn only_requested_arches_stay_pinned() {
        // The embedded release's pins go first, for every arch.
        let mut manifest = ArtifactManifest::embedded().unwrap();
        let kubeadm = manifest.get("kubeadm").unwrap();
        assert_eq!(kubeadm.sha256.len(), 2);
        reset_kubernetes_binaries(&mut manifest, &v("1.38.0")).unwrap();
        for arch in [Arch::Amd64, Arch::Arm64] {
            assert_eq!(
                missing_binary_pin(&manifest, &format!("linux-{}", arch.as_str())),
                Some("kubeadm")
            );
        }

        // An amd64 build host resolving arm64 only pins itself for the
        // kubeadm probe; that pin is dropped again afterwards.
        for (arch, sha) in [(Arch::Amd64, 'a'), (Arch::Arm64, 'b')] {
            for entry in kube_binary_entries(&mut manifest) {
                entry.sha256.insert(
                    format!("linux-{}", arch.as_str()),
                    sha.to_string().repeat(64),
                );
            }
        }
        drop_kubernetes_binary_pins(&mut manifest, Arch::Amd64);
        for name in KUBE_BINS {
            let entry = manifest.get(name).unwrap();
            assert_eq!(entry.version, "1.38.0");
            assert_eq!(entry.sha256.keys().collect::<Vec<_>>(), ["linux-arm64"]);
            assert_eq!(entry.sha256.values().collect::<Vec<_>>(), [&"b".repeat(64)]);
        }
        assert_eq!(missing_binary_pin(&manifest, "linux-arm64"), None);
        assert_eq!(
            missing_binary_pin(&manifest, "linux-amd64"),
            Some("kubeadm")
        );
        // Unrelated binaries keep their embedded pins.
        assert_eq!(manifest.get("containerd").unwrap().version, "2.1.4");
        assert_eq!(manifest.get("containerd").unwrap().sha256.len(), 2);
    }

    #[test]
    fn rejects_multi_minor_jump() {
        assert!(check_minor_hop(&v("1.33.13"), &v("1.35.0")).is_err());
        assert!(check_minor_hop(&v("1.33.13"), &v("2.0.0")).is_err());
        assert!(check_minor_hop(&v("1.34.0"), &v("1.33.0")).is_err());
    }

    #[test]
    fn allows_same_minor_and_single_hop() {
        assert!(check_minor_hop(&v("1.33.3"), &v("1.33.13")).is_ok());
        assert!(check_minor_hop(&v("1.33.13"), &v("1.34.1")).is_ok());
    }

    #[test]
    fn updates_only_control_plane_image_pins() {
        let mut manifest = ArtifactManifest::embedded().unwrap();
        let images = fixture_images();
        let pinned: Vec<(ImageRef, String)> = images
            .iter()
            .map(|i| (i.clone(), DIGEST.to_string()))
            .collect();
        let changed = apply_image_pins(&mut manifest, &pinned).unwrap();
        assert_eq!(changed, CONTROL_PLANE_IMAGES.len());

        for image in &images {
            let entry = manifest.get(&image.name).unwrap();
            assert_eq!(entry.version, image.version(), "{}", image.name);
            assert_eq!(entry.sha256.len(), IMAGE_TARGETS.len());
            for key in IMAGE_TARGETS {
                assert_eq!(entry.sha256.get(key).unwrap(), DIGEST);
            }
        }
        // Unrelated artifacts keep their pins.
        let kubelet = manifest.get("kubelet").unwrap();
        assert_eq!(kubelet.version, "1.38.0");
        let calico = manifest.get("calico-node").unwrap();
        assert_eq!(calico.version, "3.33.1");
    }

    #[test]
    fn rejects_non_hex_digest() {
        let mut manifest = ArtifactManifest::embedded().unwrap();
        let images = fixture_images();
        let bad = vec![(images[0].clone(), "not-a-digest".to_string())];
        assert!(apply_image_pins(&mut manifest, &bad).is_err());
    }

    #[test]
    fn extracts_last_valid_digest_from_redirect_chain() {
        let dump = "\
HTTP/1.1 307 Temporary Redirect\r\n\
location: https://us-west1-docker.pkg.dev/v2/k8s-artifacts-prod/kube-apiserver/manifests/v1.34.1\r\n\
\r\n\
HTTP/1.1 200 OK\r\n\
Docker-Content-Digest: sha256:9F2B1E6D0C3A4B5D6E7F8091A2B3C4D5E6F708192A3B4C5D6E7F8091A2B3C4D5\r\n\
\r\n";
        assert_eq!(extract_digest(dump).as_deref(), Some(DIGEST));
        assert_eq!(extract_digest("HTTP/1.1 200 OK\r\nserver: nginx\r\n"), None);
        assert_eq!(
            extract_digest("docker-content-digest: sha256:short\r\n"),
            None
        );
    }

    #[test]
    fn builds_registry_manifest_url() {
        assert_eq!(
            registry_manifest_url("registry.k8s.io/coredns/coredns:v1.12.0").unwrap(),
            "https://registry.k8s.io/v2/coredns/coredns/manifests/v1.12.0"
        );
        assert!(registry_manifest_url("no-tag").is_err());
    }
}
