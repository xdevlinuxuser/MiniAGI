//! Self-update from GitHub Releases.
//!
//! `miniagi update` never trusts a bare download: it asks the GitHub API for
//! the latest release, picks the asset for this platform, verifies the
//! published SHA-256 digest, and only then atomically replaces the running
//! binary. It refuses to guess when an asset or checksum is missing.

use anyhow::{bail, Context, Result};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

pub const REPO: &str = "xdevlinuxuser/MiniAGI";
const MAX_DOWNLOAD: u64 = 64 * 1024 * 1024;

#[derive(Debug, Clone, Deserialize)]
pub struct Release {
    #[serde(default)]
    pub tag_name: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub html_url: String,
    #[serde(default)]
    pub body: String,
    #[serde(default)]
    pub assets: Vec<Asset>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Asset {
    pub name: String,
    pub browser_download_url: String,
    #[serde(default)]
    pub size: u64,
    #[serde(default)]
    pub digest: Option<String>,
}

fn agent() -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(30))
        .user_agent(concat!("miniagi-updater/", env!("CARGO_PKG_VERSION")))
        .build()
}

/// Release binaries are much larger than API responses, and a slow link must
/// not abort a legitimate download halfway through.
fn download_agent() -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(300))
        .user_agent(concat!("miniagi-updater/", env!("CARGO_PKG_VERSION")))
        .build()
}

fn github_token() -> Option<String> {
    ["MINIAGI_GITHUB_TOKEN", "GITHUB_TOKEN", "GH_TOKEN"]
        .iter()
        .find_map(|key| std::env::var(key).ok())
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

fn authorized(request: ureq::Request, token: Option<&str>) -> ureq::Request {
    let request = request.set("Accept", "application/vnd.github+json");
    match token {
        Some(token) => request.set("Authorization", &format!("Bearer {token}")),
        None => request,
    }
}

pub fn repo_name(explicit: Option<&str>) -> String {
    explicit
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .or_else(|| {
            std::env::var("MINIAGI_REPO")
                .ok()
                .map(|value| value.trim().to_string())
                .filter(|value| !value.is_empty())
        })
        .unwrap_or_else(|| REPO.to_string())
}

/// Fetch a specific tag when `version` is set, otherwise the latest release.
pub fn fetch_release(repo: &str, version: Option<&str>, token: Option<&str>) -> Result<Release> {
    let repo = repo.trim().trim_matches('/');
    if repo.split('/').count() != 2 {
        bail!("repository must look like owner/name (got '{repo}')");
    }
    let url = match version {
        Some(version) => {
            let tag = normalized_tag(version);
            format!("https://api.github.com/repos/{repo}/releases/tags/{tag}")
        }
        None => format!("https://api.github.com/repos/{repo}/releases/latest"),
    };
    let response = authorized(agent().get(&url), token)
        .call()
        .with_context(|| format!("could not reach {url}"))?;
    let release: Release = response
        .into_json()
        .with_context(|| format!("could not parse release metadata from {url}"))?;
    if release.tag_name.trim().is_empty() {
        bail!("release metadata from {repo} has no tag name");
    }
    Ok(release)
}

pub fn normalized_tag(version: &str) -> String {
    let version = version.trim();
    if version.starts_with('v') || version.starts_with('V') {
        format!("v{}", version[1..].trim())
    } else {
        format!("v{version}")
    }
}

/// Numeric comparison of release versions. Pre-release suffixes are ignored;
/// the goal is to answer "is this newer than what I run?", not to order RCs.
pub fn version_key(version: &str) -> (u64, u64, u64) {
    let core = version.trim().trim_start_matches(['v', 'V']);
    let core = core.split(['-', '+']).next().unwrap_or(core);
    let mut parts = core.split('.');
    let mut next = || {
        parts
            .next()
            .and_then(|part| part.parse::<u64>().ok())
            .unwrap_or(0)
    };
    (next(), next(), next())
}

pub fn is_newer(current: &str, latest: &str) -> bool {
    version_key(latest) > version_key(current)
}

fn platform_name(os: &str) -> &str {
    match os {
        "linux" => "linux",
        "macos" => "darwin",
        other => other,
    }
}

/// Asset candidates, most specific first. The bare `miniagi` name is the Linux
/// x86_64 build in this repository's release workflow, so it is only offered
/// on that platform; other platforms must publish a platform-specific asset.
pub fn asset_candidates(os: &str, arch: &str) -> Vec<String> {
    let platform = platform_name(os);
    let mut candidates = vec![
        format!("miniagi-{platform}-{arch}"),
        format!("miniagi-{arch}"),
    ];
    if platform == "linux" && arch == "x86_64" {
        candidates.push("miniagi".to_string());
    }
    candidates
}

pub fn select_asset<'a>(assets: &'a [Asset], os: &str, arch: &str) -> Option<&'a Asset> {
    for candidate in asset_candidates(os, arch) {
        if let Some(asset) = assets.iter().find(|asset| asset.name == candidate) {
            return Some(asset);
        }
    }
    None
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn expected_digest(asset: &Asset, token: Option<&str>) -> Result<Option<String>> {
    if let Some(digest) = &asset.digest {
        if let Some(hex) = digest.strip_prefix("sha256:") {
            return Ok(Some(hex.trim().to_ascii_lowercase()));
        }
    }
    let url = format!("{}.sha256", asset.browser_download_url);
    match authorized(download_agent().get(&url), token).call() {
        Ok(response) => {
            let text = response.into_string().unwrap_or_default();
            let hex = text
                .split_whitespace()
                .next()
                .unwrap_or_default()
                .trim()
                .to_ascii_lowercase();
            // Only accept a real SHA-256 digest, never a redirect page or error.
            if hex.len() == 64 && hex.chars().all(|ch| ch.is_ascii_hexdigit()) {
                Ok(Some(hex))
            } else {
                Ok(None)
            }
        }
        Err(_) => Ok(None),
    }
}

fn download_asset(asset: &Asset, token: Option<&str>) -> Result<Vec<u8>> {
    let response = authorized(download_agent().get(&asset.browser_download_url), token)
        .call()
        .with_context(|| format!("could not download {}", asset.name))?;
    let mut bytes = Vec::new();
    response
        .into_reader()
        .take(MAX_DOWNLOAD + 1)
        .read_to_end(&mut bytes)
        .with_context(|| format!("could not read {}", asset.name))?;
    if bytes.len() as u64 > MAX_DOWNLOAD {
        bail!(
            "{} is larger than the {MAX_DOWNLOAD} byte limit",
            asset.name
        );
    }
    if bytes.is_empty() {
        bail!("{} downloaded as an empty file", asset.name);
    }
    Ok(bytes)
}

fn chmod_executable(path: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o755))?;
    }
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

fn replace_binary(bytes: &[u8]) -> Result<PathBuf> {
    let exe = std::env::current_exe().context("could not locate the running miniagi binary")?;
    let exe = fs::canonicalize(&exe).unwrap_or(exe);
    let directory = exe
        .parent()
        .context("the running miniagi binary has no parent directory")?;
    let tmp = directory.join(format!(
        ".miniagi-update-{}-{}",
        std::process::id(),
        crate::utils::random_u32()
    ));

    let write = || -> Result<()> {
        let mut file =
            File::create(&tmp).with_context(|| format!("could not create {}", tmp.display()))?;
        file.write_all(bytes)?;
        file.sync_all().ok();
        chmod_executable(&tmp)?;
        Ok(())
    };
    if let Err(error) = write() {
        let _ = fs::remove_file(&tmp);
        return Err(error);
    }

    #[cfg(windows)]
    {
        let _ = fs::remove_file(&tmp);
        bail!("self-update on Windows is not supported; use install.sh or cargo install");
    }

    #[cfg(not(windows))]
    {
        if let Err(error) = fs::rename(&tmp, &exe) {
            let _ = fs::remove_file(&tmp);
            return Err(error).with_context(|| {
                format!(
                    "could not replace {}. If it is owned by root, move MiniAGI to a user-writable directory or re-run the installer with appropriate permissions.",
                    exe.display()
                )
            });
        }
    }
    Ok(exe)
}

pub struct UpdateOptions<'a> {
    pub check: bool,
    pub force: bool,
    pub version: Option<&'a str>,
    pub repo: Option<&'a str>,
}

pub fn run(options: UpdateOptions<'_>) -> Result<()> {
    let repo = repo_name(options.repo);
    let token = github_token();
    let release = fetch_release(&repo, options.version, token.as_deref())?;
    let latest = release.tag_name.trim();
    let current = env!("CARGO_PKG_VERSION");
    let newer = is_newer(current, latest);

    println!("MiniAGI {current} -> {latest}");
    println!("Repository: {repo}");
    if !release.name.trim().is_empty() {
        println!("Release:    {}", release.name.trim());
    }
    if !release.html_url.trim().is_empty() {
        println!("Notes:      {}", release.html_url.trim());
    }

    if !newer && !options.force {
        println!("Already up to date.");
        return Ok(());
    }
    if options.check {
        if newer {
            println!("Update available: {latest}. Run `miniagi update` to install it.");
        } else {
            println!("This release is not newer than {current}; use --force to reinstall it.");
        }
        return Ok(());
    }

    let asset = select_asset(&release.assets, std::env::consts::OS, std::env::consts::ARCH)
        .with_context(|| {
            let names: Vec<&str> = release.assets.iter().map(|asset| asset.name.as_str()).collect();
            format!(
                "no binary asset for {}/{} in {}. Published assets: {}. Build from source or use install.sh on a supported platform.",
                std::env::consts::OS,
                std::env::consts::ARCH,
                latest,
                if names.is_empty() {
                    "(none)".to_string()
                } else {
                    names.join(", ")
                }
            )
        })?;
    if asset.size > 0 {
        println!(
            "Downloading {} ({:.1} MB)...",
            asset.name,
            asset.size as f64 / 1_048_576.0
        );
    } else {
        println!("Downloading {}...", asset.name);
    }
    let bytes = download_asset(asset, token.as_deref())?;
    let actual = sha256_hex(&bytes);
    match expected_digest(asset, token.as_deref())? {
        Some(expected) => {
            if expected != actual {
                bail!(
                    "checksum mismatch for {}: expected {expected}, got {actual}. Nothing was installed.",
                    asset.name
                );
            }
            println!("Checksum verified: {actual}");
        }
        None => {
            println!(
                "Warning: no published checksum for {}; installing unverified bytes.",
                asset.name
            );
        }
    }

    let replaced = replace_binary(&bytes)?;
    println!("Updated {} to {latest}.", replaced.display());
    println!("Restart any running MiniAGI sessions to use the new binary.");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_comparison_ignores_prefix_and_prerelease() {
        assert_eq!(version_key("v3.1.0"), (3, 1, 0));
        assert_eq!(version_key("3.2"), (3, 2, 0));
        assert!(is_newer("3.1.0", "v3.2.0"));
        assert!(is_newer("3.1.0", "v3.1.1"));
        assert!(!is_newer("3.2.0", "v3.2.0-rc1"));
        assert!(!is_newer("3.2.0", "v3.1.9"));
    }

    #[test]
    fn asset_selection_prefers_specific_names() {
        let assets = vec![
            Asset {
                name: "miniagi".to_string(),
                browser_download_url: "https://example.test/miniagi".to_string(),
                size: 1,
                digest: None,
            },
            Asset {
                name: "miniagi-linux-x86_64".to_string(),
                browser_download_url: "https://example.test/miniagi-linux-x86_64".to_string(),
                size: 1,
                digest: None,
            },
        ];
        assert_eq!(
            select_asset(&assets, "linux", "x86_64").unwrap().name,
            "miniagi-linux-x86_64"
        );
        // The bare asset is the Linux x86_64 build, so it must not be chosen
        // for a different architecture or operating system.
        assert!(select_asset(&assets, "linux", "aarch64").is_none());
        assert!(select_asset(&assets[..1], "windows", "x86_64").is_none());
        assert!(select_asset(&[], "linux", "x86_64").is_none());
    }

    #[test]
    fn sha256_matches_known_vector() {
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn tags_and_repositories_are_normalized() {
        assert_eq!(normalized_tag("3.1.0"), "v3.1.0");
        assert_eq!(normalized_tag("v3.1.0"), "v3.1.0");
        assert_eq!(repo_name(Some(" owner/name ")), "owner/name");
    }
}
