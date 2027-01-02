//! `kurin self-update` (alias `update`): download, SHA-256 verify, and
//! atomically replace the running `kurin` binary from GitHub Releases or a
//! custom mirror (`--base-url` / `KURIN_BASE_URL`).

use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use clap::Args;
use flate2::read::GzDecoder;
use miette::{IntoDiagnostic, Result};
use semver::Version;
use sha2::{Digest, Sha256};

const DEFAULT_REPO: &str = "weironz/kurin";
const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Options for `kurin self-update` (`kurin update`).
#[derive(Args, Debug, Clone)]
pub struct SelfUpdateArgs {
    /// Target version tag (e.g. `v0.7.0` or `0.7.0`). Defaults to the latest release.
    #[arg(long, value_name = "VER")]
    pub version: Option<String>,
    /// Only check whether a newer release is available; do not download or replace.
    #[arg(long)]
    pub check: bool,
    /// Download and reinstall even when already on the target version.
    #[arg(long)]
    pub force: bool,
    /// GitHub repository in `owner/repo` form (falls back to `KURIN_REPO`,
    /// default `weironz/kurin`).
    #[arg(long)]
    pub repo: Option<String>,
    /// Custom releases base URL mirroring GitHub Releases layout
    /// (`<base>/download/<tag>/<asset>` and `<base>/latest/download/<asset>`;
    /// falls back to `KURIN_BASE_URL`).
    #[arg(long, value_name = "URL")]
    pub base_url: Option<String>,
    /// Override destination binary path (defaults to the current executable).
    #[arg(long, value_name = "FILE")]
    pub path: Option<PathBuf>,
}

/// Result of a `self-update` invocation (used for output formatting and tests).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SelfUpdateOutcome {
    pub current: String,
    pub target: String,
    pub status: UpdateStatus,
    pub path: PathBuf,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpdateStatus {
    UpToDate,
    UpdateAvailable,
    Updated,
}

impl UpdateStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::UpToDate => "up-to-date",
            Self::UpdateAvailable => "update-available",
            Self::Updated => "updated",
        }
    }
}

/// Entry point called by `kurin self-update` / `kurin update`.
pub async fn run(args: &SelfUpdateArgs, json: bool) -> Result<()> {
    let outcome = execute(args, CURRENT_VERSION).await?;
    if json {
        let doc = serde_json::json!({
            "current": outcome.current,
            "target": outcome.target,
            "status": outcome.status.as_str(),
            "path": outcome.path,
        });
        println!("{}", serde_json::to_string_pretty(&doc).into_diagnostic()?);
        return Ok(());
    }

    match outcome.status {
        UpdateStatus::UpToDate => {
            println!(
                "kurin {} is already up to date (latest: {})",
                outcome.current, outcome.target
            );
        }
        UpdateStatus::UpdateAvailable => {
            println!(
                "update available: kurin {} -> {} (run `kurin self-update` to install)",
                outcome.current, outcome.target
            );
        }
        UpdateStatus::Updated => {
            println!(
                "updated kurin: {} -> {} ({})",
                outcome.current,
                outcome.target,
                outcome.path.display()
            );
        }
    }
    Ok(())
}

/// Execute the self-update flow against an explicit `current_version` string
/// (parameterized for deterministic unit tests).
pub async fn execute(args: &SelfUpdateArgs, current_version: &str) -> Result<SelfUpdateOutcome> {
    let _ = rustls::crypto::ring::default_provider().install_default();

    let asset = release_asset_name()?;
    let dest = resolve_target_path(args.path.as_deref())?;
    let repo = args
        .repo
        .clone()
        .or_else(|| {
            std::env::var("KURIN_REPO")
                .ok()
                .filter(|v| !v.trim().is_empty())
        })
        .unwrap_or_else(|| DEFAULT_REPO.to_string());
    let base_url_override = args.base_url.clone().or_else(|| {
        std::env::var("KURIN_BASE_URL")
            .ok()
            .filter(|v| !v.trim().is_empty())
    });
    let is_default_github = base_url_override.is_none();
    let base = base_url_override
        .as_deref()
        .map(|s| s.trim_end_matches('/').to_string())
        .unwrap_or_else(|| format!("https://github.com/{}/releases", repo.trim_matches('/')));

    let user_agent = format!("kurin/{current_version}");
    let client = reqwest::Client::builder()
        .user_agent(&user_agent)
        .build()
        .into_diagnostic()?;
    let no_redirect = reqwest::Client::builder()
        .user_agent(&user_agent)
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .into_diagnostic()?;

    let resolved_tag = match args.version.as_deref() {
        Some(raw) => Some(normalize_tag(raw)?),
        None => resolve_latest_tag(&no_redirect, &client, &base, &repo, is_default_github).await?,
    };

    let current_semver = Version::parse(current_version.trim_start_matches('v')).ok();

    if let Some(tag) = resolved_tag.as_deref() {
        let target_ver_str = tag.trim_start_matches('v');
        let target_semver = Version::parse(target_ver_str).ok();

        if args.check {
            let status = match (&current_semver, &target_semver) {
                (Some(cur), Some(tgt)) if tgt > cur => UpdateStatus::UpdateAvailable,
                (Some(cur), Some(tgt)) if tgt == cur => UpdateStatus::UpToDate,
                _ if target_ver_str == current_version.trim_start_matches('v') => {
                    UpdateStatus::UpToDate
                }
                _ => UpdateStatus::UpdateAvailable,
            };
            return Ok(SelfUpdateOutcome {
                current: current_version.to_string(),
                target: tag.to_string(),
                status,
                path: dest,
            });
        }

        if !args.force {
            match (&current_semver, &target_semver) {
                (Some(cur), Some(tgt)) if tgt == cur => {
                    return Ok(SelfUpdateOutcome {
                        current: current_version.to_string(),
                        target: tag.to_string(),
                        status: UpdateStatus::UpToDate,
                        path: dest,
                    });
                }
                // Automatic latest check must not silently downgrade a newer
                // local/dev build unless `--version` or `--force` was requested.
                (Some(cur), Some(tgt)) if tgt < cur && args.version.is_none() => {
                    return Ok(SelfUpdateOutcome {
                        current: current_version.to_string(),
                        target: tag.to_string(),
                        status: UpdateStatus::UpToDate,
                        path: dest,
                    });
                }
                _ if target_ver_str == current_version.trim_start_matches('v') => {
                    return Ok(SelfUpdateOutcome {
                        current: current_version.to_string(),
                        target: tag.to_string(),
                        status: UpdateStatus::UpToDate,
                        path: dest,
                    });
                }
                _ => {}
            }
        }
    } else if args.check {
        return Err(miette::miette!(
            "cannot determine latest version from `{base}` (no /releases/tag/<ver> redirect); pass --version"
        ));
    }

    let (archive_url, target_label) = match resolved_tag {
        Some(tag) => (format!("{base}/download/{tag}/{asset}"), tag),
        None => (
            format!("{base}/latest/download/{asset}"),
            "latest".to_string(),
        ),
    };
    let sha_url = format!("{archive_url}.sha256");

    eprintln!("[self-update] fetching {archive_url}");
    let sha_text = fetch_text(&client, &sha_url).await?;
    let expected_sha = parse_sha256_file(&sha_text, asset)?;
    let archive_bytes = fetch_bytes(&client, &archive_url).await?;

    verify_sha256(&archive_bytes, &expected_sha, asset)?;
    let binary = extract_kurin_binary(&archive_bytes)?;
    replace_binary_atomically(&dest, &binary)?;

    Ok(SelfUpdateOutcome {
        current: current_version.to_string(),
        target: target_label,
        status: UpdateStatus::Updated,
        path: dest,
    })
}

/// Platform release archive name matching `.github/workflows/release.yml`
/// and `scripts/install.sh`.
pub fn release_asset_name() -> Result<&'static str> {
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    {
        Ok("kurin-x86_64-linux-musl.tar.gz")
    }
    #[cfg(all(target_os = "linux", target_arch = "aarch64"))]
    {
        Ok("kurin-aarch64-linux-musl.tar.gz")
    }
    #[cfg(not(any(
        all(target_os = "linux", target_arch = "x86_64"),
        all(target_os = "linux", target_arch = "aarch64")
    )))]
    {
        Err(miette::miette!(
            "pre-built kurin binaries are only published for linux x86_64 and aarch64"
        ))
    }
}

/// Normalize a user-supplied version string (`0.7.0` or `v0.7.0`) into a `v`-prefixed tag.
pub fn normalize_tag(raw: &str) -> Result<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.contains('/') || trimmed.contains("..") {
        return Err(miette::miette!("invalid release version `{raw}`"));
    }
    let normalized = if trimmed.starts_with('v') {
        trimmed.to_string()
    } else {
        format!("v{trimmed}")
    };
    // Ensure the version part parses as semver so typos fail before network calls.
    Version::parse(normalized.trim_start_matches('v'))
        .map_err(|e| miette::miette!("invalid semver version `{raw}`: {e}"))?;
    Ok(normalized)
}

/// Parse a release tag from a GitHub `/releases/tag/<tag>` redirect Location.
pub fn parse_tag_from_redirect(location: &str) -> Option<String> {
    let path = location.split(['?', '#']).next()?;
    let idx = path.rfind("/tag/")?;
    let tag = path[idx + "/tag/".len()..].trim_matches('/');
    if tag.is_empty() || tag.contains('/') {
        return None;
    }
    Some(tag.to_string())
}

/// Resolve the latest release tag.
///
/// Prefers the `GET <base>/latest` redirect (never hits GitHub's 60 req/hr
/// unauthenticated REST API quota), falling back to the GitHub Releases REST
/// API when using GitHub directly.
async fn resolve_latest_tag(
    no_redirect: &reqwest::Client,
    client: &reqwest::Client,
    base: &str,
    repo: &str,
    is_default_github: bool,
) -> Result<Option<String>> {
    let latest_url = format!("{base}/latest");
    if let Ok(resp) = no_redirect.get(&latest_url).send().await {
        if resp.status().is_redirection() {
            if let Some(loc) = resp
                .headers()
                .get(reqwest::header::LOCATION)
                .and_then(|v| v.to_str().ok())
            {
                if let Some(tag) = parse_tag_from_redirect(loc) {
                    return Ok(Some(tag));
                }
            }
        }
    }

    if !is_default_github {
        return Ok(None);
    }

    let api_url = format!(
        "https://api.github.com/repos/{}/releases/latest",
        repo.trim_matches('/')
    );
    let mut req = client
        .get(&api_url)
        .header(reqwest::header::ACCEPT, "application/vnd.github+json");
    if let Ok(token) = std::env::var("GH_TOKEN").or_else(|_| std::env::var("GITHUB_TOKEN")) {
        let token = token.trim();
        if !token.is_empty() {
            req = req.bearer_auth(token);
        }
    }
    let resp = req
        .send()
        .await
        .map_err(|e| miette::miette!("failed to query latest release from {api_url}: {e}"))?;
    if !resp.status().is_success() {
        return Err(miette::miette!(
            "failed to resolve latest release from {api_url}: HTTP {}",
            resp.status()
        ));
    }
    let body: serde_json::Value = resp
        .json()
        .await
        .map_err(|e| miette::miette!("invalid JSON from {api_url}: {e}"))?;
    let tag = body
        .get("tag_name")
        .and_then(|v| v.as_str())
        .ok_or_else(|| miette::miette!("GitHub release response missing `tag_name`"))?;
    Ok(Some(tag.to_string()))
}

async fn fetch_text(client: &reqwest::Client, url: &str) -> Result<String> {
    let resp = client
        .get(url)
        .send()
        .await
        .map_err(|e| miette::miette!("download failed ({url}): {e}"))?;
    if !resp.status().is_success() {
        return Err(miette::miette!(
            "download failed ({url}): HTTP {}",
            resp.status()
        ));
    }
    resp.text()
        .await
        .map_err(|e| miette::miette!("failed reading response ({url}): {e}"))
}

async fn fetch_bytes(client: &reqwest::Client, url: &str) -> Result<Vec<u8>> {
    let resp = client
        .get(url)
        .send()
        .await
        .map_err(|e| miette::miette!("download failed ({url}): {e}"))?;
    if !resp.status().is_success() {
        return Err(miette::miette!(
            "download failed ({url}): HTTP {}",
            resp.status()
        ));
    }
    resp.bytes()
        .await
        .map(|b| b.to_vec())
        .map_err(|e| miette::miette!("failed reading response ({url}): {e}"))
}

/// Parse a `sha256sum`-format sidecar file (`<64-hex>  <filename>` or bare `<64-hex>`).
pub fn parse_sha256_file(content: &str, expected_asset: &str) -> Result<String> {
    let line = content
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .ok_or_else(|| miette::miette!("empty sha256 checksum file"))?;
    let mut parts = line.split_whitespace();
    let digest = parts
        .next()
        .ok_or_else(|| miette::miette!("missing digest in sha256 checksum file"))?
        .to_ascii_lowercase();
    if digest.len() != 64 || !digest.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(miette::miette!(
            "malformed sha256 digest `{digest}` in checksum file"
        ));
    }
    if let Some(raw_name) = parts.next() {
        let name = raw_name.trim_start_matches('*');
        let base = Path::new(name)
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or(name);
        if base != expected_asset {
            return Err(miette::miette!(
                "sha256 file is for `{base}`, expected `{expected_asset}`"
            ));
        }
    }
    Ok(digest)
}

fn verify_sha256(bytes: &[u8], expected_hex: &str, asset: &str) -> Result<()> {
    let actual = hex_lower(&Sha256::digest(bytes));
    if actual != expected_hex {
        return Err(miette::miette!(
            "sha256 mismatch for {asset}: expected {expected_hex}, got {actual}"
        ));
    }
    Ok(())
}

fn hex_lower(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

/// Extract the `kurin` executable from a release `.tar.gz` archive.
pub fn extract_kurin_binary(archive_gz: &[u8]) -> Result<Vec<u8>> {
    let decoder = GzDecoder::new(archive_gz);
    let mut archive = tar::Archive::new(decoder);
    let entries = archive
        .entries()
        .map_err(|e| miette::miette!("failed to read release archive: {e}"))?;

    for entry in entries {
        let mut entry =
            entry.map_err(|e| miette::miette!("corrupt entry in release archive: {e}"))?;
        if !entry.header().entry_type().is_file() {
            continue;
        }
        let path = entry
            .path()
            .map_err(|e| miette::miette!("invalid entry path in release archive: {e}"))?;
        if path.file_name().and_then(|s| s.to_str()) == Some("kurin") {
            let mut buf = Vec::new();
            entry
                .read_to_end(&mut buf)
                .map_err(|e| miette::miette!("failed extracting `kurin` binary: {e}"))?;
            if buf.is_empty() {
                return Err(miette::miette!("extracted `kurin` binary is empty"));
            }
            return Ok(buf);
        }
    }

    Err(miette::miette!(
        "release archive did not contain a `kurin` binary"
    ))
}

fn resolve_target_path(override_path: Option<&Path>) -> Result<PathBuf> {
    if let Some(p) = override_path {
        return Ok(p.to_path_buf());
    }
    let exe = std::env::current_exe()
        .map_err(|e| miette::miette!("failed to determine current executable path: {e}"))?;
    Ok(std::fs::canonicalize(&exe).unwrap_or(exe))
}

/// Write `binary` into a temporary file in `dest`'s parent directory, chmod
/// `0755`, fsync, and atomically rename over `dest`.
pub fn replace_binary_atomically(dest: &Path, binary: &[u8]) -> Result<()> {
    let parent = dest
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));

    let mut tmp = tempfile::Builder::new()
        .prefix(".kurin-self-update-")
        .tempfile_in(parent)
        .map_err(|e| {
            if e.kind() == std::io::ErrorKind::PermissionDenied {
                miette::miette!(
                    "permission denied writing to {} (to replace {}); re-run with sudo: `sudo kurin self-update`",
                    parent.display(),
                    dest.display()
                )
            } else {
                miette::miette!(
                    "failed to create staging file in {}: {e}",
                    parent.display()
                )
            }
        })?;

    tmp.write_all(binary)
        .and_then(|()| tmp.flush())
        .and_then(|()| tmp.as_file().sync_all())
        .map_err(|e| miette::miette!("failed writing staged binary: {e}"))?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(tmp.path(), std::fs::Permissions::from_mode(0o755))
            .map_err(|e| miette::miette!("failed setting executable permissions: {e}"))?;
    }

    tmp.persist(dest).map_err(|e| {
        if e.error.kind() == std::io::ErrorKind::PermissionDenied {
            miette::miette!(
                "permission denied replacing {}; re-run with sudo: `sudo kurin self-update`",
                dest.display()
            )
        } else {
            miette::miette!("failed replacing {}: {}", dest.display(), e.error)
        }
    })?;

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::write::GzEncoder;
    use flate2::Compression;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    fn make_release_tar_gz(binary_bytes: &[u8]) -> (Vec<u8>, String) {
        let mut tar_buf = Vec::new();
        {
            let mut builder = tar::Builder::new(&mut tar_buf);
            let mut header = tar::Header::new_gnu();
            header.set_size(binary_bytes.len() as u64);
            header.set_mode(0o755);
            header.set_cksum();
            builder
                .append_data(&mut header, "kurin", binary_bytes)
                .unwrap();
            builder.finish().unwrap();
        }
        let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(&tar_buf).unwrap();
        let gz = encoder.finish().unwrap();
        let sha = hex_lower(&Sha256::digest(&gz));
        (gz, sha)
    }

    async fn spawn_mock_release_server(
        latest_tag: &'static str,
        archive: Vec<u8>,
        sha_body: String,
    ) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let asset = release_asset_name().unwrap().to_string();
        let archive_path = format!("/releases/download/{latest_tag}/{asset}");
        let sha_path = format!("{archive_path}.sha256");

        tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                let mut req_buf = [0u8; 4096];
                let n = sock.read(&mut req_buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&req_buf[..n]);
                let path = req
                    .lines()
                    .next()
                    .and_then(|l| l.split_whitespace().nth(1))
                    .unwrap_or("");

                if path == "/releases/latest" {
                    let resp = format!(
                        "HTTP/1.1 302 Found\r\nLocation: http://{addr}/releases/tag/{latest_tag}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    );
                    let _ = sock.write_all(resp.as_bytes()).await;
                } else if path == sha_path {
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{sha_body}",
                        sha_body.len()
                    );
                    let _ = sock.write_all(resp.as_bytes()).await;
                } else if path == archive_path {
                    let hdr = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        archive.len()
                    );
                    let _ = sock.write_all(hdr.as_bytes()).await;
                    let _ = sock.write_all(&archive).await;
                } else {
                    let _ = sock
                        .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                        .await;
                }
            }
        });

        format!("http://{addr}/releases")
    }

    #[test]
    fn normalize_tag_accepts_bare_and_prefixed_semver() {
        assert_eq!(normalize_tag("0.7.0").unwrap(), "v0.7.0");
        assert_eq!(normalize_tag("v0.7.0").unwrap(), "v0.7.0");
        assert_eq!(normalize_tag("0.7.0-rc.1").unwrap(), "v0.7.0-rc.1");
        assert!(normalize_tag("../etc/passwd").is_err());
        assert!(normalize_tag("not-a-version").is_err());
    }

    #[test]
    fn parse_tag_from_redirect_extracts_tag() {
        assert_eq!(
            parse_tag_from_redirect("https://github.com/weironz/kurin/releases/tag/v0.7.0"),
            Some("v0.7.0".to_string())
        );
        assert_eq!(
            parse_tag_from_redirect("https://example.com/releases/tag/v1.2.3?foo=bar"),
            Some("v1.2.3".to_string())
        );
        assert_eq!(
            parse_tag_from_redirect("https://example.com/releases"),
            None
        );
    }

    #[test]
    fn parse_sha256_file_validates_format_and_asset() {
        let asset = "kurin-x86_64-linux-musl.tar.gz";
        let digest = "a".repeat(64);
        assert_eq!(
            parse_sha256_file(&format!("{digest}  {asset}\n"), asset).unwrap(),
            digest
        );
        assert_eq!(parse_sha256_file(&digest, asset).unwrap(), digest);
        assert!(parse_sha256_file(&format!("{digest}  other.tar.gz\n"), asset).is_err());
        assert!(parse_sha256_file("deadbeef  kurin-x86_64-linux-musl.tar.gz", asset).is_err());
    }

    #[tokio::test]
    async fn execute_downloads_verifies_and_atomically_replaces_binary() {
        let asset = release_asset_name().unwrap();
        let new_bin = b"#!/bin/sh\necho kurin 0.7.0\n";
        let (archive, sha) = make_release_tar_gz(new_bin);
        let base_url =
            spawn_mock_release_server("v0.7.0", archive, format!("{sha}  {asset}\n")).await;

        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("kurin");
        std::fs::write(&target, b"old-binary").unwrap();

        let args = SelfUpdateArgs {
            version: None,
            check: false,
            force: false,
            repo: Some(DEFAULT_REPO.to_string()),
            base_url: Some(base_url),
            path: Some(target.clone()),
        };

        let outcome = execute(&args, "0.6.1").await.unwrap();
        assert_eq!(outcome.status, UpdateStatus::Updated);
        assert_eq!(outcome.target, "v0.7.0");
        assert_eq!(std::fs::read(&target).unwrap(), new_bin);

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&target).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o755);
        }
    }

    #[tokio::test]
    async fn execute_rejects_checksum_mismatch_without_touching_binary() {
        let asset = release_asset_name().unwrap();
        let (archive, _sha) = make_release_tar_gz(b"tampered");
        let bad_sha = "0".repeat(64);
        let base_url =
            spawn_mock_release_server("v0.7.0", archive, format!("{bad_sha}  {asset}\n")).await;

        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("kurin");
        std::fs::write(&target, b"original-binary").unwrap();

        let args = SelfUpdateArgs {
            version: Some("0.7.0".to_string()),
            check: false,
            force: false,
            repo: Some(DEFAULT_REPO.to_string()),
            base_url: Some(base_url),
            path: Some(target.clone()),
        };

        let err = execute(&args, "0.6.1").await.unwrap_err();
        assert!(err.to_string().contains("sha256 mismatch"), "{err}");
        assert_eq!(std::fs::read(&target).unwrap(), b"original-binary");
    }

    #[tokio::test]
    async fn execute_check_and_up_to_date_skip_download() {
        let asset = release_asset_name().unwrap();
        let (archive, sha) = make_release_tar_gz(b"new-binary");
        let base_url =
            spawn_mock_release_server("v0.7.0", archive, format!("{sha}  {asset}\n")).await;

        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("kurin");
        std::fs::write(&target, b"keep-me").unwrap();

        let check_args = SelfUpdateArgs {
            version: None,
            check: true,
            force: false,
            repo: Some(DEFAULT_REPO.to_string()),
            base_url: Some(base_url.clone()),
            path: Some(target.clone()),
        };
        let check_res = execute(&check_args, "0.6.1").await.unwrap();
        assert_eq!(check_res.status, UpdateStatus::UpdateAvailable);
        assert_eq!(std::fs::read(&target).unwrap(), b"keep-me");

        let same_args = SelfUpdateArgs {
            check: false,
            ..check_args
        };
        let same_res = execute(&same_args, "0.7.0").await.unwrap();
        assert_eq!(same_res.status, UpdateStatus::UpToDate);
        assert_eq!(std::fs::read(&target).unwrap(), b"keep-me");
    }
}
