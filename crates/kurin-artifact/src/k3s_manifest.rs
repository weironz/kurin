//! Dynamic k3s manifest for a non-embedded k3s release (`create cluster`,
//! `package create base --distribution k3s --kubernetes <ver>`).
//!
//! The embedded manifest pins one k3s release (`k3s` and the optional
//! `k3s-airgap` tarball). Any other release needs those two entries
//! re-pinned:
//!
//! - the release is the target version with k3s's build suffix
//!   ([`k3s_release`]: `1.38.0` -> `1.38.0+k3s1`, an explicit `+k3s2` is
//!   kept, prereleases pass through);
//! - the pins come from the release's own `sha256sum-{arch}.txt` asset,
//!   fetched over HTTPS so the later download is a SHA-trust transfer
//!   rather than a blind fetch — one file per node architecture,
//!   zone-rewritten when the CN mirror zone is active.
//!
//! k3s ships as one self-contained binary, so no binary has to run on the
//! control machine and every architecture resolves the same way.
//! Everything else in the manifest is left untouched.

use std::process::Command;

use miette::Result;
use semver::Version;

use crate::artifact::{Arch, ArtifactManifest};

/// The k3s release for `target`, matching
/// `kurin_components::upgrade::k3s_release`: a plain semver gets k3s's
/// default `+k3s1` build suffix, an explicit build is kept
/// (`1.37.1` -> `1.37.1+k3s1`, `1.38.0-rc3` -> `1.38.0-rc3+k3s1`,
/// `1.38.0+k3s2` -> `1.38.0+k3s2`).
pub fn k3s_release(target: &Version) -> String {
    if target.build.is_empty() {
        format!("{target}+k3s1")
    } else {
        target.to_string()
    }
}

/// One architecture's pins, parsed from a release's
/// `sha256sum-{arch}.txt`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct K3sArchPins {
    /// sha256 of the k3s binary (`k3s` on amd64, `k3s-arm64` on arm64).
    pub binary: String,
    /// sha256 of `k3s-airgap-images-{arch}.tar`; `None` when the release
    /// ships none.
    pub airgap: Option<String>,
}

/// The bundle manifest re-pinned to the k3s release of `target` for one
/// architecture.
pub async fn k3s_manifest_for(
    target: &Version,
    arch: Arch,
    zone: crate::zone::Zone,
) -> Result<ArtifactManifest> {
    k3s_manifest_for_arches(target, &[arch], zone).await
}

/// The bundle manifest re-pinned to the k3s release of `target` for every
/// architecture in `arches`: each gets its own `sha256sum-{arch}.txt`.
pub async fn k3s_manifest_for_arches(
    target: &Version,
    arches: &[Arch],
    zone: crate::zone::Zone,
) -> Result<ArtifactManifest> {
    if arches.is_empty() {
        return Err(miette::miette!(
            "no node architectures to resolve k3s {} for",
            k3s_release(target)
        ));
    }
    let mut manifest = ArtifactManifest::embedded()?;
    let release = k3s_release(target);
    let mut pins: Vec<(Arch, K3sArchPins)> = Vec::with_capacity(arches.len());
    for arch in arches {
        if pins.iter().any(|(done, _)| done == arch) {
            continue;
        }
        let arch_pins = resolve_arch_pins(&release, *arch, zone).await?;
        pins.push((*arch, arch_pins));
    }
    apply_k3s_pins(&mut manifest, &release, &pins)?;
    Ok(manifest)
}

/// Resolve one architecture's pins, trying the zone-rewritten URL first
/// and falling back to the upstream asset. The first candidate that
/// fetches *and* parses wins: a mirror answering with anything but the
/// checksum file counts as a failure.
async fn resolve_arch_pins(
    release: &str,
    arch: Arch,
    zone: crate::zone::Zone,
) -> Result<K3sArchPins> {
    let upstream = sha256sum_url(release, arch);
    let rewritten = crate::zone::rewrite(&upstream, zone);
    let mut candidates: Vec<&str> = Vec::with_capacity(2);
    candidates.push(&rewritten);
    if rewritten != upstream {
        candidates.push(&upstream);
    }
    let mut errors: Vec<String> = Vec::new();
    for candidate in candidates {
        let text = match fetch_text(candidate).await {
            Ok(text) => text,
            Err(e) => {
                errors.push(format!("{candidate}: {e}"));
                continue;
            }
        };
        match parse_k3s_sha256sum(&text, arch) {
            Ok(pins) => return Ok(pins),
            Err(e) => errors.push(format!("{candidate}: {e}")),
        }
    }
    Err(miette::miette!(
        "no source returned the k3s checksums of {release} for {arch} ({})",
        errors.join("; ")
    ))
}

/// `https://github.com/k3s-io/k3s/releases/download/v{release}/sha256sum-{arch}.txt`
fn sha256sum_url(release: &str, arch: Arch) -> String {
    format!(
        "https://github.com/k3s-io/k3s/releases/download/v{release}/sha256sum-{}.txt",
        arch.as_str()
    )
}

/// Parse one architecture's `sha256sum-{arch}.txt`: lines of
/// `<sha256><whitespace><filename>` (a leading `*` or `./` on the file
/// name is tolerated). Only the two assets kurin ships are picked out;
/// everything else (`*.tar.zst`, `*.tar.gz`, `k3s-images.txt`) is ignored.
/// The binary must be listed with a 64-hex sha256; the airgap tarball is
/// optional.
pub fn parse_k3s_sha256sum(text: &str, arch: Arch) -> Result<K3sArchPins> {
    let binary_name = binary_asset(arch);
    let airgap_name = airgap_asset(arch);
    let mut binary = None;
    let mut airgap = None;
    for line in text.lines() {
        let Some((hash, name)) = line.trim().split_once(char::is_whitespace) else {
            continue;
        };
        let name = name
            .trim_start()
            .trim_start_matches('*')
            .trim_start_matches("./");
        if name == binary_name && binary.is_none() {
            binary = Some(checked_sha256(&binary_name, hash)?);
        } else if name == airgap_name && airgap.is_none() {
            airgap = Some(checked_sha256(&airgap_name, hash)?);
        }
    }
    let binary = binary.ok_or_else(|| {
        miette::miette!("k3s checksum file for {arch} has no `{binary_name}` line")
    })?;
    Ok(K3sArchPins { binary, airgap })
}

/// `hash` lowercased, or an error when it is not 64 hex chars.
fn checked_sha256(asset: &str, hash: &str) -> Result<String> {
    if hash.len() == 64 && hash.chars().all(|c| c.is_ascii_hexdigit()) {
        Ok(hash.to_ascii_lowercase())
    } else {
        Err(miette::miette!(
            "k3s checksum line for `{asset}` is not a sha256: `{hash:.80}`"
        ))
    }
}

/// Release asset name of the k3s binary: docker-style, `k3s` on amd64
/// and `k3s-<arch>` otherwise (the manifest's `k3s{asset_arch}` template).
fn binary_asset(arch: Arch) -> String {
    match arch {
        Arch::Amd64 => "k3s".to_string(),
        Arch::Arm64 => "k3s-arm64".to_string(),
    }
}

/// Release asset name of the airgap image tarball.
fn airgap_asset(arch: Arch) -> String {
    format!("k3s-airgap-images-{}.tar", arch.as_str())
}

/// Re-pin the manifest's `k3s` and `k3s-airgap` entries to `release`:
/// the version is set and the sha256 map rebuilt from `pins`, one
/// `linux-{arch}` key per architecture (the airgap entry only for the
/// architectures whose release ships the tarball). Every other entry is
/// left untouched.
pub fn apply_k3s_pins(
    manifest: &mut ArtifactManifest,
    release: &str,
    pins: &[(Arch, K3sArchPins)],
) -> Result<()> {
    // Both entries are located before anything is written.
    let k3s = entry_index(manifest, "k3s")?;
    let airgap = entry_index(manifest, "k3s-airgap")?;

    let entry = &mut manifest.artifacts[k3s];
    entry.version = release.to_string();
    entry.sha256.clear();
    for (arch, arch_pins) in pins {
        entry
            .sha256
            .insert(format!("linux-{}", arch.as_str()), arch_pins.binary.clone());
    }

    let entry = &mut manifest.artifacts[airgap];
    entry.version = release.to_string();
    entry.sha256.clear();
    for (arch, arch_pins) in pins {
        if let Some(sha) = &arch_pins.airgap {
            entry
                .sha256
                .insert(format!("linux-{}", arch.as_str()), sha.clone());
        }
    }
    Ok(())
}

fn entry_index(manifest: &ArtifactManifest, name: &str) -> Result<usize> {
    manifest
        .artifacts
        .iter()
        .position(|e| e.name == name)
        .ok_or_else(|| miette::miette!("embedded manifest has no `{name}` entry"))
}

/// Minimal fetch of a small text resource, the same `curl` as
/// `dynamic_manifest::fetch_text` (the checksums are verified as hex by
/// the parser).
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
    use super::*;

    /// `sha256sum-{amd64,arm64}.txt` of v1.37.1+k3s1, byte for byte as
    /// published upstream (`<sha256>␣␣<asset>`).
    const AMD64_SUMS: &str = "\
202d334501e61561354a2d45f4fe36d3a4104a3c95a9d2c9c47587c704864014  k3s-airgap-images-amd64.tar
b4fc2c9bd131aaa390c5dfbe1bfcddf99a24c9a4809f004b71743e6bb9011204  k3s-airgap-images-amd64.tar.gz
865b2a63ad7a63fc0db17b7fc2985bf4ae11d5ae93ca1472be6218d20aeb6b23  k3s-airgap-images-amd64.tar.zst
92b94582eb7b34a8cf532e6006842b9ed215a6783cf56a3dd6271fd35243b2c0  k3s
";
    const ARM64_SUMS: &str = "\
f16f71f9f75ed3ba08204ec54e59e9928cc8da6326b7fae5afac84a8c6a6e8df  k3s-airgap-images-arm64.tar
d26ded86189def652dba00532a5b3cd866800e6a450bf194e1431027b6d0aafc  k3s-airgap-images-arm64.tar.gz
b3bd28d3a20144927b25ebb1d255a16ce55bb050b9af5e63abd1bf91c0838fe5  k3s-airgap-images-arm64.tar.zst
a1561ca4aef8b99f5588a840d4468ac39c8c1cd92470bbcb9634823fa221741a  k3s-arm64
";
    const AMD64_BINARY: &str = "92b94582eb7b34a8cf532e6006842b9ed215a6783cf56a3dd6271fd35243b2c0";
    const AMD64_AIRGAP: &str = "202d334501e61561354a2d45f4fe36d3a4104a3c95a9d2c9c47587c704864014";
    const ARM64_BINARY: &str = "a1561ca4aef8b99f5588a840d4468ac39c8c1cd92470bbcb9634823fa221741a";
    const ARM64_AIRGAP: &str = "f16f71f9f75ed3ba08204ec54e59e9928cc8da6326b7fae5afac84a8c6a6e8df";

    fn v(x: &str) -> Version {
        Version::parse(x).unwrap()
    }

    /// A well-formed 64-hex placeholder pin.
    fn sha(digit: u8) -> String {
        (digit as char).to_string().repeat(64)
    }

    /// An entry as comparable data (`ArtifactEntry` has no `PartialEq`).
    fn json(manifest: &ArtifactManifest, name: &str) -> serde_json::Value {
        serde_json::to_value(manifest.get(name).expect("entry exists")).unwrap()
    }

    // -- k3s_release ---------------------------------------------------

    #[test]
    fn k3s_release_appends_the_default_build_to_a_plain_version() {
        assert_eq!(k3s_release(&v("1.37.1")), "1.37.1+k3s1");
        assert_eq!(k3s_release(&v("1.38.0")), "1.38.0+k3s1");
    }

    #[test]
    fn k3s_release_appends_the_default_build_to_a_prerelease() {
        assert_eq!(k3s_release(&v("1.38.0-rc3")), "1.38.0-rc3+k3s1");
    }

    #[test]
    fn k3s_release_keeps_an_explicit_build() {
        assert_eq!(k3s_release(&v("1.38.0+k3s2")), "1.38.0+k3s2");
        assert_eq!(k3s_release(&v("1.38.0-rc3+k3s1")), "1.38.0-rc3+k3s1");
    }

    // -- parse_k3s_sha256sum -------------------------------------------

    #[test]
    fn parses_amd64_sums_and_ignores_unrelated_assets() {
        let text = format!("{AMD64_SUMS}{}  k3s-images.txt\n", sha(0));
        let pins = parse_k3s_sha256sum(&text, Arch::Amd64).unwrap();
        assert_eq!(pins.binary, AMD64_BINARY);
        assert_eq!(pins.airgap.as_deref(), Some(AMD64_AIRGAP));
    }

    #[test]
    fn parses_arm64_sums() {
        let pins = parse_k3s_sha256sum(ARM64_SUMS, Arch::Arm64).unwrap();
        assert_eq!(pins.binary, ARM64_BINARY);
        assert_eq!(pins.airgap.as_deref(), Some(ARM64_AIRGAP));
    }

    #[test]
    fn tolerates_binary_mode_dot_slash_and_crlf_lines() {
        let text =
            format!("{AMD64_BINARY} *./k3s\r\n{AMD64_AIRGAP}\t./k3s-airgap-images-amd64.tar\r\n");
        let pins = parse_k3s_sha256sum(&text, Arch::Amd64).unwrap();
        assert_eq!(pins.binary, AMD64_BINARY);
        assert_eq!(pins.airgap.as_deref(), Some(AMD64_AIRGAP));
    }

    #[test]
    fn airgap_tarball_is_optional() {
        let pins = parse_k3s_sha256sum(&format!("{AMD64_BINARY}  k3s\n"), Arch::Amd64).unwrap();
        assert_eq!(pins.binary, AMD64_BINARY);
        assert_eq!(pins.airgap, None);
    }

    #[test]
    fn lowercases_the_pins() {
        let text = format!("{}  k3s\n", AMD64_BINARY.to_ascii_uppercase());
        let pins = parse_k3s_sha256sum(&text, Arch::Amd64).unwrap();
        assert_eq!(pins.binary, AMD64_BINARY);
    }

    #[test]
    fn rejects_a_missing_binary() {
        // The amd64 asset is `k3s`: it does not satisfy arm64, and the
        // airgap tarball alone never does.
        assert!(parse_k3s_sha256sum(AMD64_SUMS, Arch::Arm64).is_err());
        assert!(parse_k3s_sha256sum(
            "202d334501e61561354a2d45f4fe36d3a4104a3c95a9d2c9c47587c704864014  k3s-airgap-images-amd64.tar\n",
            Arch::Amd64
        )
        .is_err());
        assert!(parse_k3s_sha256sum("", Arch::Amd64).is_err());
    }

    #[test]
    fn rejects_a_binary_hash_that_is_not_a_sha256() {
        let short = &AMD64_BINARY[..63];
        assert!(parse_k3s_sha256sum(&format!("{short}  k3s\n"), Arch::Amd64).is_err());
        let non_hex = format!("{}g  k3s\n", &AMD64_BINARY[..63]);
        assert!(parse_k3s_sha256sum(&non_hex, Arch::Amd64).is_err());
    }

    #[test]
    fn rejects_an_airgap_hash_that_is_not_a_sha256() {
        let text = format!(
            "{AMD64_BINARY}  k3s\n{}  k3s-airgap-images-amd64.tar\n",
            "z".repeat(64)
        );
        assert!(parse_k3s_sha256sum(&text, Arch::Amd64).is_err());
    }

    #[test]
    fn builds_the_release_checksum_url() {
        assert_eq!(
            sha256sum_url("1.38.0-rc3+k3s1", Arch::Amd64),
            "https://github.com/k3s-io/k3s/releases/download/v1.38.0-rc3+k3s1/sha256sum-amd64.txt"
        );
        assert_eq!(
            sha256sum_url("1.38.0+k3s1", Arch::Arm64),
            "https://github.com/k3s-io/k3s/releases/download/v1.38.0+k3s1/sha256sum-arm64.txt"
        );
    }

    // -- apply_k3s_pins ------------------------------------------------

    fn pins(binary: u8, airgap: Option<u8>) -> K3sArchPins {
        K3sArchPins {
            binary: sha(binary),
            airgap: airgap.map(sha),
        }
    }

    #[test]
    fn repins_k3s_entries_for_every_arch_and_leaves_the_rest_alone() {
        let embedded = ArtifactManifest::embedded().unwrap();
        let mut manifest = embedded.clone();
        apply_k3s_pins(
            &mut manifest,
            "1.38.0-rc3+k3s1",
            &[
                (Arch::Amd64, pins(1, Some(2))),
                (Arch::Arm64, pins(3, None)),
            ],
        )
        .unwrap();

        let k3s = manifest.get("k3s").unwrap();
        assert_eq!(k3s.version, "1.38.0-rc3+k3s1");
        assert_eq!(k3s.sha256.len(), 2);
        assert_eq!(k3s.sha256["linux-amd64"], sha(1));
        assert_eq!(k3s.sha256["linux-arm64"], sha(3));
        // Only the arch whose release ships the tarball is pinned.
        let airgap = manifest.get("k3s-airgap").unwrap();
        assert_eq!(airgap.version, "1.38.0-rc3+k3s1");
        assert_eq!(airgap.sha256.len(), 1);
        assert_eq!(airgap.sha256["linux-amd64"], sha(2));
        assert!(airgap.optional, "the entry keeps its other fields");

        // Unrelated artifacts keep their pins, and nothing is added or
        // removed.
        assert_eq!(manifest.artifacts.len(), embedded.artifacts.len());
        for entry in &embedded.artifacts {
            if entry.name == "k3s" || entry.name == "k3s-airgap" {
                continue;
            }
            assert_eq!(json(&manifest, &entry.name), json(&embedded, &entry.name));
        }
    }

    #[test]
    fn drops_the_stale_pin_of_an_arch_that_is_not_resolved() {
        let mut manifest = ArtifactManifest::embedded().unwrap();
        assert_eq!(manifest.get("k3s").unwrap().sha256.len(), 2);
        apply_k3s_pins(
            &mut manifest,
            "1.38.0+k3s1",
            &[(Arch::Amd64, pins(1, Some(2)))],
        )
        .unwrap();
        assert_eq!(
            manifest
                .get("k3s")
                .unwrap()
                .sha256
                .keys()
                .collect::<Vec<_>>(),
            vec!["linux-amd64"]
        );
        assert_eq!(
            manifest
                .get("k3s-airgap")
                .unwrap()
                .sha256
                .keys()
                .collect::<Vec<_>>(),
            vec!["linux-amd64"]
        );
    }

    #[test]
    fn resolving_the_embedded_release_reproduces_the_embedded_pins() {
        let embedded = ArtifactManifest::embedded().unwrap();
        let release = crate::version::K3S_VERSION;
        let pins = [
            (
                Arch::Amd64,
                parse_k3s_sha256sum(AMD64_SUMS, Arch::Amd64).unwrap(),
            ),
            (
                Arch::Arm64,
                parse_k3s_sha256sum(ARM64_SUMS, Arch::Arm64).unwrap(),
            ),
        ];
        let mut manifest = embedded.clone();
        apply_k3s_pins(&mut manifest, release, &pins).unwrap();
        assert_eq!(json(&manifest, "k3s"), json(&embedded, "k3s"));
        assert_eq!(json(&manifest, "k3s-airgap"), json(&embedded, "k3s-airgap"));
    }

    #[test]
    fn rejects_a_manifest_without_the_k3s_entries() {
        let mut manifest = ArtifactManifest {
            version: 1,
            artifacts: Vec::new(),
        };
        assert!(apply_k3s_pins(&mut manifest, "1.38.0+k3s1", &[]).is_err());
    }

    #[tokio::test]
    async fn resolves_nothing_without_architectures() {
        assert!(
            k3s_manifest_for_arches(&v("1.38.0"), &[], crate::zone::Zone::Global)
                .await
                .is_err()
        );
    }
}
