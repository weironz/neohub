use anyhow::{anyhow, bail, Context, Result};
use reqwest::redirect::Policy;
use reqwest::Client;
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::time::Duration;

pub const DEFAULT_REPO: &str = "weironz/neohub";

#[derive(Debug, Clone, Serialize)]
pub struct UpdateCheck {
    pub current: String,
    pub latest: String,
    pub update_available: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct UpdateOutcome {
    pub current: String,
    pub target: String,
    pub updated: bool,
    pub path: Option<PathBuf>,
}

pub fn current_version() -> String {
    env!("CARGO_PKG_VERSION").to_string()
}

pub fn normalize_tag(input: &str) -> String {
    let trimmed = input.trim();
    let bare = trimmed.trim_start_matches(['v', 'V']);
    format!("v{bare}")
}

pub fn parse_version(version: &str) -> Option<(u64, u64, u64)> {
    let clean = version.trim().trim_start_matches(['v', 'V']);
    let core = clean.split(['-', '+']).next().unwrap_or(clean);
    let mut parts = core.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?.parse().ok()?;
    let patch = parts.next()?.parse().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some((major, minor, patch))
}

pub fn is_newer(candidate: &str, current: &str) -> bool {
    match (parse_version(candidate), parse_version(current)) {
        (Some(candidate), Some(current)) => candidate > current,
        _ => false,
    }
}

fn normalize_repo(repo: Option<&str>) -> Result<&str> {
    let repo = repo
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or(DEFAULT_REPO)
        .trim_end_matches('/');
    let mut parts = repo.split('/');
    match (parts.next(), parts.next(), parts.next()) {
        (Some(owner), Some(name), None) if !owner.is_empty() && !name.is_empty() => Ok(repo),
        _ => bail!("invalid GitHub repository slug '{repo}' (expected owner/repo)"),
    }
}

fn build_http_client() -> Result<Client> {
    Client::builder()
        .user_agent(format!("neohub/{}", current_version()))
        .redirect(Policy::limited(10))
        .connect_timeout(Duration::from_secs(20))
        .timeout(Duration::from_secs(600))
        .build()
        .context("failed to build HTTP client")
}

async fn resolve_latest_tag(client: &Client, repo: &str) -> Result<String> {
    let url = format!("https://github.com/{repo}/releases/latest");
    let resp = client
        .head(&url)
        .timeout(Duration::from_secs(30))
        .send()
        .await
        .with_context(|| format!("failed to query {url}"))?;
    let status = resp.status();
    if !status.is_success() {
        bail!("failed to resolve latest release for {repo}: HTTP {status}");
    }
    let final_url = resp.url().as_str().to_string();
    let path = final_url
        .split(['?', '#'])
        .next()
        .unwrap_or(&final_url)
        .trim_end_matches('/');
    let tag = path
        .rsplit('/')
        .next()
        .filter(|segment| !segment.is_empty() && *segment != "latest")
        .ok_or_else(|| anyhow!("could not determine latest release tag from {final_url}"))?;
    Ok(normalize_tag(tag))
}

async fn resolve_target(client: &Client, repo: &str, target: Option<&str>) -> Result<String> {
    match target.map(str::trim).filter(|value| !value.is_empty()) {
        Some(value) if !value.eq_ignore_ascii_case("latest") => Ok(normalize_tag(value)),
        _ => resolve_latest_tag(client, repo).await,
    }
}

async fn try_download(
    client: &Client,
    repo: &str,
    tag: &str,
    asset: &str,
) -> Result<Option<Vec<u8>>> {
    let url = format!("https://github.com/{repo}/releases/download/{tag}/{asset}");
    let resp = client
        .get(&url)
        .send()
        .await
        .with_context(|| format!("failed to download {url}"))?;
    let status = resp.status();
    if status == reqwest::StatusCode::NOT_FOUND {
        return Ok(None);
    }
    if !status.is_success() {
        bail!("failed to download {url}: HTTP {status}");
    }
    let bytes = resp
        .bytes()
        .await
        .with_context(|| format!("failed to read response body for {url}"))?;
    Ok(Some(bytes.to_vec()))
}

fn expected_sha256(sums: &str, asset: &str) -> Option<String> {
    for line in sums.lines() {
        let mut fields = line.split_whitespace();
        let (Some(hash), Some(name)) = (fields.next(), fields.next()) else {
            continue;
        };
        let name = name.trim_start_matches('*');
        if name == asset && hash.len() == 64 && hash.chars().all(|c| c.is_ascii_hexdigit()) {
            return Some(hash.to_ascii_lowercase());
        }
    }
    None
}

fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hex::encode(hasher.finalize())
}

pub async fn check_for_update(repo: Option<&str>, target: Option<&str>) -> Result<UpdateCheck> {
    let repo = normalize_repo(repo)?;
    let client = build_http_client()?;
    let latest = resolve_target(&client, repo, target).await?;
    let current = current_version();
    let update_available = is_newer(&latest, &current);
    Ok(UpdateCheck {
        current,
        latest,
        update_available,
    })
}

pub async fn self_update(repo: Option<&str>, target: Option<&str>) -> Result<UpdateOutcome> {
    if !cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        bail!("self-update is currently only supported on Linux x86_64");
    }
    let repo = normalize_repo(repo)?;
    let client = build_http_client()?;
    let tag = resolve_target(&client, repo, target).await?;
    let current = current_version();
    let explicit_target = target
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(|value| !value.eq_ignore_ascii_case("latest"))
        .unwrap_or(false);

    let same_version = tag.trim_start_matches(['v', 'V']) == current;
    if same_version || (!explicit_target && !is_newer(&tag, &current)) {
        return Ok(UpdateOutcome {
            current,
            target: tag,
            updated: false,
            path: None,
        });
    }

    let primary_asset = format!("neohub-{tag}-linux-x86_64");
    let legacy_asset = format!("neohub-cli-{tag}-linux-x86_64");
    let (asset, bytes) = match try_download(&client, repo, &tag, &primary_asset).await? {
        Some(bytes) => (primary_asset, bytes),
        None => match try_download(&client, repo, &tag, &legacy_asset).await? {
            Some(bytes) => (legacy_asset, bytes),
            None => bail!(
                "release {tag} has no CLI asset for linux-x86_64 (tried {primary_asset}, {legacy_asset})"
            ),
        },
    };

    let sums = try_download(&client, repo, &tag, "SHA256SUMS")
        .await?
        .ok_or_else(|| {
            anyhow!(
                "release {tag} does not provide SHA256SUMS; refusing to install unverified binary"
            )
        })?;
    let sums_text = String::from_utf8(sums).context("SHA256SUMS is not valid UTF-8")?;
    let expected = expected_sha256(&sums_text, &asset)
        .ok_or_else(|| anyhow!("SHA256SUMS for {tag} has no valid checksum entry for {asset}"))?;
    let actual = sha256_hex(&bytes);
    if actual != expected {
        bail!("SHA-256 checksum mismatch for {asset} (expected {expected}, got {actual})");
    }

    let exe_path = std::env::current_exe().context("failed to resolve current executable path")?;
    let target_path = std::fs::canonicalize(&exe_path).unwrap_or(exe_path);
    install_binary(&bytes, &target_path)?;

    Ok(UpdateOutcome {
        current,
        target: tag,
        updated: true,
        path: Some(target_path),
    })
}

#[cfg(unix)]
fn install_binary(bytes: &[u8], target: &Path) -> Result<()> {
    use std::io::Write;
    use std::os::unix::fs::PermissionsExt;

    let parent = target
        .parent()
        .ok_or_else(|| anyhow!("invalid executable path: {}", target.display()))?;
    let file_name = target
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("neohub");
    let tmp_path = parent.join(format!(".{file_name}.update-{}", std::process::id()));
    let _ = std::fs::remove_file(&tmp_path);

    let write_result = (|| -> Result<()> {
        let mut file = std::fs::File::create(&tmp_path).with_context(|| {
            format!(
                "failed to create temporary file in {} (check directory permissions; try running with sudo)",
                parent.display()
            )
        })?;
        file.write_all(bytes)
            .context("failed to write updated binary")?;
        file.sync_all().context("failed to flush updated binary")?;
        std::fs::set_permissions(&tmp_path, std::fs::Permissions::from_mode(0o755))
            .context("failed to mark updated binary executable")?;
        std::fs::rename(&tmp_path, target).with_context(|| {
            format!(
                "failed to replace {} (check directory permissions; try running with sudo)",
                target.display()
            )
        })?;
        Ok(())
    })();

    if write_result.is_err() {
        let _ = std::fs::remove_file(&tmp_path);
    }
    write_result
}

#[cfg(not(unix))]
fn install_binary(_bytes: &[u8], _target: &Path) -> Result<()> {
    bail!("self-update is currently only supported on Linux x86_64")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_release_tags() {
        assert_eq!(normalize_tag("0.0.4"), "v0.0.4");
        assert_eq!(normalize_tag("v0.0.4"), "v0.0.4");
        assert_eq!(normalize_tag(" V1.2.3 "), "v1.2.3");
    }

    #[test]
    fn compares_semantic_versions() {
        assert!(is_newer("v0.0.4", "0.0.3"));
        assert!(is_newer("0.1.0", "0.0.9"));
        assert!(is_newer("v1.0.0-rc1", "0.9.9"));
        assert!(!is_newer("v0.0.3", "0.0.3"));
        assert!(!is_newer("v0.0.2", "0.0.3"));
        assert!(!is_newer("not-a-version", "0.0.3"));
    }

    #[test]
    fn parses_sha256sums_entries() {
        let sums = "\
aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa  neohub-server-v0.0.4-linux-x86_64.tar.gz
bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb  neohub-v0.0.4-linux-x86_64
cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc *neohub-cli-v0.0.3-linux-x86_64
";
        assert_eq!(
            expected_sha256(sums, "neohub-v0.0.4-linux-x86_64").as_deref(),
            Some("bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb")
        );
        assert_eq!(
            expected_sha256(sums, "neohub-cli-v0.0.3-linux-x86_64").as_deref(),
            Some("cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc")
        );
        assert_eq!(expected_sha256(sums, "missing"), None);
    }

    #[test]
    fn rejects_invalid_repo_slugs() {
        assert_eq!(
            normalize_repo(Some("weironz/neohub")).unwrap(),
            "weironz/neohub"
        );
        assert_eq!(normalize_repo(None).unwrap(), DEFAULT_REPO);
        assert!(normalize_repo(Some("invalid")).is_err());
        assert!(normalize_repo(Some("a/b/c")).is_err());
    }
}
