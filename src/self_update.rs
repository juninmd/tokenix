use anyhow::{anyhow, Context, Result};
use colored::Colorize;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs::File;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const GITHUB_REPO: &str = "juninmd/tokenix";
const USER_AGENT: &str = concat!("tokenix/", env!("CARGO_PKG_VERSION"));
const CACHE_TTL_SECS: u64 = 86400; // 24 hours
/// A checksum manifest is a few hundred bytes; 64 KB is generous.
const MAX_CHECKSUM_BYTES: u64 = 64 * 1024;
/// Hard ceiling on a release binary, applied on top of the declared asset size.
const MAX_BINARY_BYTES: u64 = 512 * 1024 * 1024;
/// The release JSON lists a handful of assets; a megabyte is far beyond that.
const MAX_RELEASE_JSON_BYTES: u64 = 1024 * 1024;

/// Read at most `cap` bytes as UTF-8 text; a longer body is an error, not a truncation.
fn read_text_capped<R: Read>(reader: R, cap: u64) -> Result<String> {
    let mut buf = Vec::new();
    reader.take(cap + 1).read_to_end(&mut buf)?;
    if buf.len() as u64 > cap {
        anyhow::bail!("response exceeds the {cap}-byte limit");
    }
    String::from_utf8(buf).map_err(|_| anyhow!("response is not valid UTF-8"))
}

/// Stream `reader` into `writer`, hashing as it goes; fails once more than `cap` bytes arrive.
fn copy_hashed_capped<R: Read, W: Write>(mut reader: R, mut writer: W, cap: u64) -> Result<String> {
    let mut hasher = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    let mut total: u64 = 0;
    loop {
        let n = reader
            .read(&mut buffer)
            .with_context(|| "Error reading download stream")?;
        if n == 0 {
            break;
        }
        total += n as u64;
        if total > cap {
            anyhow::bail!("download exceeds the {cap}-byte limit");
        }
        hasher.update(&buffer[..n]);
        writer
            .write_all(&buffer[..n])
            .with_context(|| "Error writing to temporary file")?;
    }
    writer.flush()?;
    Ok(hex::encode(hasher.finalize()))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Version {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
    pub pre: Option<String>,
}

impl Version {
    pub fn parse(s: &str) -> Option<Self> {
        let clean = s.trim().strip_prefix('v').unwrap_or(s.trim());
        let (core, pre) = match clean.split_once('-') {
            Some((c, p)) => (c, Some(p.to_string())),
            None => (clean, None),
        };
        let parts: Vec<&str> = core.split('.').collect();
        if parts.len() < 3 {
            return None;
        }
        let major = parts[0].parse().ok()?;
        let minor = parts[1].parse().ok()?;
        let patch = parts[2].parse().ok()?;
        Some(Self {
            major,
            minor,
            patch,
            pre,
        })
    }
}

impl PartialOrd for Version {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

/// Compare pre-release tags identifier by identifier (semver §11): numeric
/// identifiers by value, so `rc.10` is after `rc.9`, not before it.
fn cmp_prerelease(a: &str, b: &str) -> std::cmp::Ordering {
    let mut left = a.split('.');
    let mut right = b.split('.');
    loop {
        match (left.next(), right.next()) {
            (None, None) => return std::cmp::Ordering::Equal,
            (None, Some(_)) => return std::cmp::Ordering::Less,
            (Some(_), None) => return std::cmp::Ordering::Greater,
            (Some(x), Some(y)) => {
                let ord = match (x.parse::<u64>(), y.parse::<u64>()) {
                    (Ok(nx), Ok(ny)) => nx.cmp(&ny),
                    _ => x.cmp(y),
                };
                if ord != std::cmp::Ordering::Equal {
                    return ord;
                }
            }
        }
    }
}

impl Ord for Version {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        match self.major.cmp(&other.major) {
            std::cmp::Ordering::Equal => match self.minor.cmp(&other.minor) {
                std::cmp::Ordering::Equal => match self.patch.cmp(&other.patch) {
                    std::cmp::Ordering::Equal => match (&self.pre, &other.pre) {
                        (None, None) => std::cmp::Ordering::Equal,
                        (None, Some(_)) => std::cmp::Ordering::Greater,
                        (Some(_), None) => std::cmp::Ordering::Less,
                        (Some(a), Some(b)) => cmp_prerelease(a, b),
                    },
                    other => other,
                },
                other => other,
            },
            other => other,
        }
    }
}

#[derive(Debug, Deserialize, Clone)]
pub struct ReleaseAsset {
    pub name: String,
    pub browser_download_url: String,
    pub size: u64,
}

#[derive(Debug, Deserialize, Clone)]
pub struct GithubRelease {
    pub tag_name: String,
    pub html_url: String,
    #[serde(default)]
    pub assets: Vec<ReleaseAsset>,
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct UpdateCache {
    pub last_checked_epoch: u64,
    pub current_version: String,
    pub latest_version: String,
    pub release_url: String,
    #[serde(default = "default_true")]
    pub auto_install: bool,
    #[serde(default)]
    pub auto_install_override: Option<bool>,
    #[serde(default)]
    pub just_updated: bool,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Serialize)]
pub struct UpdateStatusJson {
    pub current_version: String,
    pub latest_version: String,
    pub update_available: bool,
    pub release_url: String,
    pub asset_name: String,
    pub target_path: String,
    pub updated: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub auto_install: Option<bool>,
}

pub fn get_target_asset_name() -> Result<&'static str> {
    let os = std::env::consts::OS;
    let arch = std::env::consts::ARCH;

    match (os, arch) {
        ("linux", "x86_64") => Ok("tokenix-linux-x86_64"),
        ("linux", "aarch64") => Ok("tokenix-linux-aarch64"),
        ("macos", "aarch64") => Ok("tokenix-macos-aarch64"),
        ("windows", "x86_64") => {
            Ok("tokenix-windows-x86_64.exe")
        }
        _ => anyhow::bail!(
            "Unsupported platform for prebuilt binary: {os}-{arch}. Please update via `cargo install --locked tokenix`"
        ),
    }
}

/// One HTTP agent. `ureq` is a small blocking client: no async runtime, no HTTP/2
/// stack. TLS roots come from the operating system, so a corporate proxy's CA
/// that the machine already trusts keeps working.
fn build_agent(timeout: Duration, follow_redirects: bool) -> ureq::Agent {
    use ureq::tls::{RootCerts, TlsConfig};
    let mut config = ureq::Agent::config_builder()
        .user_agent(USER_AGENT)
        .timeout_global(Some(timeout))
        // Status codes are checked by the callers, with their own messages.
        .http_status_as_error(false)
        .tls_config(
            TlsConfig::builder()
                .root_certs(RootCerts::PlatformVerifier)
                .build(),
        );
    if !follow_redirects {
        config = config.max_redirects(0).max_redirects_will_error(false);
    }
    config.build().into()
}

fn create_client_with_timeout(timeout: Duration) -> Result<ureq::Agent> {
    Ok(build_agent(timeout, true))
}

fn create_client() -> Result<ureq::Agent> {
    create_client_with_timeout(Duration::from_secs(45))
}

fn create_api_client_with_timeout(timeout: Duration) -> Result<ureq::Agent> {
    // An API redirect must never carry an optional GitHub token to a different
    // origin. Release asset downloads use the separate, redirect-following agent.
    Ok(build_agent(timeout, false))
}

/// The only request that may carry a GitHub token.
fn github_api_request(
    client: &ureq::Agent,
    url: &str,
    token: Option<&str>,
) -> ureq::RequestBuilder<ureq::typestate::WithoutBody> {
    let request = client
        .get(url)
        .header("Accept", "application/vnd.github.v3+json");
    match token.map(str::trim).filter(|value| !value.is_empty()) {
        Some(value) => request.header("Authorization", format!("Bearer {value}")),
        None => request,
    }
}

/// Fail on a non-2xx response, keeping the status and a bounded body excerpt.
fn require_success(
    mut res: ureq::http::Response<ureq::Body>,
    what: &str,
) -> Result<ureq::http::Response<ureq::Body>> {
    if res.status().is_success() {
        return Ok(res);
    }
    let status = res.status();
    let body = read_text_capped(res.body_mut().as_reader(), 4 * 1024).unwrap_or_default();
    anyhow::bail!("{what}: HTTP {status} {body}")
}

pub fn fetch_release(
    client: &ureq::Agent,
    specific_version: Option<&str>,
) -> Result<GithubRelease> {
    let url = match specific_version {
        Some(v) => {
            let tag = if v.starts_with('v') {
                v.to_string()
            } else {
                format!("v{v}")
            };
            format!("https://api.github.com/repos/{GITHUB_REPO}/releases/tags/{tag}")
        }
        None => format!("https://api.github.com/repos/{GITHUB_REPO}/releases/latest"),
    };

    let token = std::env::var("GITHUB_TOKEN")
        .or_else(|_| std::env::var("GH_TOKEN"))
        .ok();
    let res = github_api_request(client, &url, token.as_deref())
        .call()
        .with_context(|| format!("Failed to connect to GitHub releases at {url}"))?;

    if res.status() == ureq::http::StatusCode::NOT_FOUND {
        anyhow::bail!("Release not found at {url}");
    }
    let mut res = require_success(res, "GitHub API error")?;

    let body = read_text_capped(res.body_mut().as_reader(), MAX_RELEASE_JSON_BYTES)
        .with_context(|| "Failed to read GitHub release JSON")?;
    let release: GithubRelease =
        serde_json::from_str(&body).with_context(|| "Failed to parse GitHub release JSON")?;
    Ok(release)
}

pub fn parse_sha256sums(content: &str, target_asset: &str) -> Option<String> {
    for line in content.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let parts: Vec<&str> = trimmed.split_whitespace().collect();
        if parts.len() >= 2 {
            let hash = parts[0];
            let filename = parts[1].strip_prefix('*').unwrap_or(parts[1]);
            if filename == target_asset {
                return Some(hash.to_lowercase());
            }
        }
    }
    None
}

fn verified_release_asset_url(
    release: &GithubRelease,
    asset: &ReleaseAsset,
) -> Result<ureq::http::Uri> {
    let url: ureq::http::Uri = asset
        .browser_download_url
        .parse()
        .with_context(|| format!("Unparseable asset URL for {}", asset.name))?;
    let expected_path = format!(
        "/{GITHUB_REPO}/releases/download/{}/{}",
        release.tag_name, asset.name
    );
    let authority = url.authority().map(|a| a.as_str()).unwrap_or_default();
    if url.scheme_str() != Some("https")
        || url.host() != Some("github.com")
        || url.port().is_some()
        // `user:pass@host`: the userinfo is part of the authority.
        || authority.contains('@')
        || url.path() != expected_path
        || url.query().is_some()
        || asset.browser_download_url.contains('#')
    {
        anyhow::bail!("Unexpected GitHub release asset URL for {}", asset.name);
    }
    Ok(url)
}

pub fn resolve_target_path(custom_path: Option<PathBuf>) -> Result<PathBuf> {
    if let Some(p) = custom_path {
        if let Some(parent) = p.parent() {
            clean_stale_old_files(parent);
        }
        return Ok(p);
    }

    let current = std::env::current_exe()?;
    let current_str = current.to_string_lossy();

    if let Some(parent) = current.parent() {
        clean_stale_old_files(parent);
    }

    // If running from a build tree (cargo run / target/debug or target/release), default to global bin dir
    if current_str.contains("target/debug")
        || current_str.contains("target\\debug")
        || current_str.contains("target/release")
        || current_str.contains("target\\release")
    {
        if let Some(bin_dir) = crate::global_bin_dir() {
            let binary_name = if cfg!(windows) {
                "tokenix.exe"
            } else {
                "tokenix"
            };
            return Ok(bin_dir.join(binary_name));
        }
    }

    Ok(current)
}

fn cache_path() -> Option<PathBuf> {
    crate::store::global_dir().map(|h| h.join("update_cache.json"))
}

fn check_lock_path() -> Option<PathBuf> {
    crate::store::global_dir().map(|h| h.join("update_check.lock"))
}

pub fn load_update_cache() -> Option<UpdateCache> {
    let path = cache_path()?;
    let file = File::open(path).ok()?;
    serde_json::from_reader(file).ok()
}

pub fn save_cache_struct(cache: &UpdateCache) -> Result<()> {
    if let Some(path) = cache_path() {
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
            crate::store::restrict_to_owner(parent);
        }
        let mut f = File::create(&path)?;
        serde_json::to_writer_pretty(&mut f, cache)?;
        crate::store::restrict_to_owner(&path);
    }
    Ok(())
}

pub fn save_update_cache(latest_version: &str, release_url: &str) {
    let existing = load_update_cache();
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);

    let cache = UpdateCache {
        last_checked_epoch: now,
        current_version: env!("CARGO_PKG_VERSION").to_string(),
        latest_version: latest_version.to_string(),
        release_url: release_url.to_string(),
        auto_install: existing.as_ref().map(|c| c.auto_install).unwrap_or(true),
        auto_install_override: existing.and_then(|c| c.auto_install_override),
        just_updated: false,
    };

    let _ = save_cache_struct(&cache);
}

/// Stamp the time of a check that could not reach the release API. The version
/// fields keep their previous values (or the running version when there are
/// none), so no spurious update hint is produced.
pub fn record_failed_update_check() {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let cache = match load_update_cache() {
        Some(c) => UpdateCache {
            last_checked_epoch: now,
            ..c
        },
        None => UpdateCache {
            last_checked_epoch: now,
            current_version: env!("CARGO_PKG_VERSION").to_string(),
            latest_version: env!("CARGO_PKG_VERSION").to_string(),
            release_url: String::new(),
            auto_install: true,
            auto_install_override: None,
            just_updated: false,
        },
    };
    let _ = save_cache_struct(&cache);
}

pub fn set_auto_install(enabled: bool) -> Result<()> {
    let path = cache_path()
        .ok_or_else(|| anyhow!("Cannot determine global directory for update cache"))?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
        crate::store::restrict_to_owner(parent);
    }
    let mut cache = load_update_cache().unwrap_or_else(|| UpdateCache {
        last_checked_epoch: 0,
        current_version: env!("CARGO_PKG_VERSION").to_string(),
        latest_version: env!("CARGO_PKG_VERSION").to_string(),
        release_url: String::new(),
        auto_install: enabled,
        auto_install_override: Some(enabled),
        just_updated: false,
    });
    cache.auto_install = enabled;
    cache.auto_install_override = Some(enabled);
    save_cache_struct(&cache)
}

pub fn is_check_enabled() -> bool {
    if std::env::var("TOKENIX_NO_UPDATE").is_ok_and(|v| v == "1" || v.eq_ignore_ascii_case("true"))
    {
        return false;
    }
    if std::env::var("CI").is_ok_and(|v| v == "true" || v == "1") {
        return false;
    }
    if let Ok(val) = std::env::var("TOKENIX_AUTO_UPDATE") {
        if val == "0" || val.eq_ignore_ascii_case("false") || val.eq_ignore_ascii_case("off") {
            return false;
        }
    }
    let cfg = crate::chunker::update_config();
    if let Some(check) = cfg.check {
        return check;
    }
    true
}

pub fn is_auto_install_enabled() -> bool {
    if !is_check_enabled() {
        return false;
    }
    if let Ok(val) = std::env::var("TOKENIX_AUTO_UPDATE") {
        if val == "0"
            || val.eq_ignore_ascii_case("false")
            || val.eq_ignore_ascii_case("off")
            || val.eq_ignore_ascii_case("no")
            || val.eq_ignore_ascii_case("notify")
        {
            return false;
        }
        if val == "1"
            || val.eq_ignore_ascii_case("true")
            || val.eq_ignore_ascii_case("auto")
            || val.eq_ignore_ascii_case("install")
        {
            return true;
        }
    }
    if let Some(override_value) = load_update_cache().and_then(|c| c.auto_install_override) {
        return override_value;
    }
    let cfg = crate::chunker::update_config();
    if let Some(auto) = cfg.auto_install {
        return auto;
    }
    load_update_cache().map(|c| c.auto_install).unwrap_or(true)
}

pub fn check_interval_secs() -> u64 {
    let hours = crate::chunker::update_config()
        .interval_hours
        .unwrap_or(CACHE_TTL_SECS / 3600);
    hours.max(1).saturating_mul(3600)
}

pub fn spawn_background_check() {
    if !is_check_enabled() {
        return;
    }

    let Some(lock) = check_lock_path() else {
        return;
    };
    if let Some(parent) = lock.parent() {
        if std::fs::create_dir_all(parent).is_err() {
            return;
        }
        crate::store::restrict_to_owner(parent);
    }
    // create_new makes the daily check single-flight across simultaneous CLI
    // launches. A crash cannot hold it forever: a later launch removes stale locks.
    let acquire = || {
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&lock)
    };
    if acquire().is_err() {
        let stale = std::fs::metadata(&lock)
            .and_then(|m| m.modified())
            .and_then(|t| t.elapsed().map_err(std::io::Error::other))
            .is_ok_and(|elapsed| elapsed >= Duration::from_secs(600));
        if !stale {
            return;
        }
        let _ = std::fs::remove_file(&lock);
        if acquire().is_err() {
            return;
        }
    }
    crate::store::restrict_to_owner(&lock);

    let exe = match std::env::current_exe() {
        Ok(e) => e,
        Err(_) => {
            let _ = std::fs::remove_file(&lock);
            return;
        }
    };

    let mut cmd = std::process::Command::new(&exe);
    cmd.arg("update")
        .arg("--check-background")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x00000008 | 0x08000000);
    }

    #[cfg(unix)]
    unsafe {
        use std::os::unix::process::CommandExt as _;
        cmd.pre_exec(|| {
            libc::setsid();
            Ok(())
        });
    }

    if cmd.spawn().is_err() {
        let _ = std::fs::remove_file(&lock);
    }
}

/// Quick check that reads local cache and displays hint, triggering a background check if cache is stale
pub fn maybe_print_update_hint() {
    if !is_check_enabled() {
        return;
    }

    let current_ver_str = env!("CARGO_PKG_VERSION");
    let current_ver = match Version::parse(current_ver_str) {
        Some(v) => v,
        None => return,
    };

    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);

    let cache = load_update_cache();

    // If an update was automatically installed, notify the user once and reset the flag
    if let Some(mut c) = cache.clone() {
        if c.just_updated {
            eprintln!(
                "{} tokenix was automatically updated to {}.",
                "✓".green().bold(),
                current_ver_str.bold()
            );
            c.just_updated = false;
            let _ = save_cache_struct(&c);
            return;
        }
    }

    let ttl = check_interval_secs();
    let is_stale = cache
        .as_ref()
        .map(|c| now.saturating_sub(c.last_checked_epoch) > ttl)
        .unwrap_or(true);

    if is_stale {
        spawn_background_check();
    }

    if let Some(c) = cache {
        if let Some(latest_ver) = Version::parse(&c.latest_version) {
            if latest_ver > current_ver {
                if is_auto_install_enabled() {
                    eprintln!(
                        "{} A newer tokenix is available: {} -> {}. Automatic updates are enabled.",
                        "tip:".cyan(),
                        current_ver_str,
                        c.latest_version.yellow()
                    );
                } else {
                    eprintln!(
                        "{} A newer tokenix is available: {} -> {}. Run '{}' to update.",
                        "tip:".cyan(),
                        current_ver_str,
                        c.latest_version.yellow(),
                        "tokenix update".bold()
                    );
                }
            }
        }
    }
}

pub fn clean_stale_old_files(target_dir: &Path) {
    if let Ok(entries) = std::fs::read_dir(target_dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
                let old_exe = name
                    .strip_prefix("tokenix.exe.old.")
                    .is_some_and(|pid| !pid.is_empty() && pid.bytes().all(|b| b.is_ascii_digit()));
                let download = name
                    .strip_prefix("tokenix_download_")
                    .and_then(|rest| rest.strip_suffix(".tmp"))
                    .is_some_and(|pid| !pid.is_empty() && pid.bytes().all(|b| b.is_ascii_digit()));
                if (old_exe || download)
                    && std::fs::metadata(&path)
                        .and_then(|m| m.modified())
                        .and_then(|t| t.elapsed().map_err(std::io::Error::other))
                        .is_ok_and(|age| age >= Duration::from_secs(86400))
                {
                    let _ = std::fs::remove_file(&path);
                }
            }
        }
    }
}

/// Swap a running Windows executable with the freshly downloaded one, rolling
/// back the rename if the new binary cannot be moved into place. Kept separate
/// from `#[cfg(windows)]` so the failure path is testable on every host.
#[cfg(any(windows, test))]
fn swap_with_backup_rename<R>(
    temp_path: &Path,
    target_path: &Path,
    old_path: &Path,
    mut rename: R,
) -> Result<()>
where
    R: FnMut(&Path, &Path) -> std::io::Result<()>,
{
    rename(target_path, old_path).with_context(|| {
        format!(
            "Failed to rename current executable {} to temporary .old backup {}",
            target_path.display(),
            old_path.display()
        )
    })?;

    if let Err(e) = rename(temp_path, target_path) {
        return match rename(old_path, target_path) {
            Ok(()) => Err(anyhow!(
                "Failed to install new binary: {e}; previous binary restored to {}",
                target_path.display()
            )),
            Err(rollback_err) => Err(anyhow!(
                "Failed to install new binary: {e}; rollback failed: {rollback_err}. \
                 Original binary remains at {} and {} is missing",
                old_path.display(),
                target_path.display()
            )),
        };
    }

    // Succeeds unless another process still holds the old file; stale cleanup
    // removes it later.
    let _ = std::fs::remove_file(old_path);
    Ok(())
}

#[cfg(any(windows, test))]
fn swap_with_backup(temp_path: &Path, target_path: &Path, old_path: &Path) -> Result<()> {
    swap_with_backup_rename(temp_path, target_path, old_path, |src, dst| {
        std::fs::rename(src, dst)
    })
}

fn replace_executable(temp_path: &Path, target_path: &Path) -> Result<()> {
    if let Some(parent) = target_path.parent() {
        std::fs::create_dir_all(parent)?;
        clean_stale_old_files(parent);
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = std::fs::metadata(temp_path)?.permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(temp_path, perms)?;
        std::fs::rename(temp_path, target_path).with_context(|| {
            format!(
                "Failed to move new binary {} to {}",
                temp_path.display(),
                target_path.display()
            )
        })?;
    }

    #[cfg(windows)]
    {
        if target_path.exists() {
            let pid = std::process::id();
            let old_path = target_path.with_file_name(format!("tokenix.exe.old.{}", pid));

            swap_with_backup(temp_path, target_path, &old_path)?;
        } else {
            std::fs::rename(temp_path, target_path).with_context(|| {
                format!(
                    "Failed to install new binary {} to {}",
                    temp_path.display(),
                    target_path.display()
                )
            })?;
        }
    }

    Ok(())
}

fn download_and_install_release(
    client: &ureq::Agent,
    release: &GithubRelease,
    target_path: &Path,
    quiet: bool,
) -> Result<String> {
    let asset_name = get_target_asset_name()?;

    let binary_asset = release
        .assets
        .iter()
        .find(|a| a.name == asset_name)
        .ok_or_else(|| {
            anyhow!(
                "Asset '{asset_name}' not found in release {}. Available assets: {:?}",
                release.tag_name,
                release.assets.iter().map(|a| &a.name).collect::<Vec<_>>()
            )
        })?;

    let checksum_asset = release
        .assets
        .iter()
        .find(|a| a.name == "sha256sums.txt")
        .ok_or_else(|| anyhow!("'sha256sums.txt' not found in release {}", release.tag_name))?;
    let checksum_url = verified_release_asset_url(release, checksum_asset)?;
    let binary_url = verified_release_asset_url(release, binary_asset)?;

    if !quiet {
        println!("Fetching sha256sums.txt...");
    }
    let mut checksums_response = require_success(
        client
            .get(checksum_url)
            .call()
            .with_context(|| "Failed to download sha256sums.txt")?,
        "GitHub returned an error for sha256sums.txt",
    )?;
    let checksums_raw = read_text_capped(
        checksums_response.body_mut().as_reader(),
        MAX_CHECKSUM_BYTES,
    )
    .with_context(|| "Failed to read sha256sums.txt content")?;

    let expected_hash = parse_sha256sums(&checksums_raw, asset_name)
        .ok_or_else(|| anyhow!("Asset '{asset_name}' not found in release checksums file"))?;

    let target_dir = target_path
        .parent()
        .ok_or_else(|| anyhow!("Target path has no parent directory"))?;
    std::fs::create_dir_all(target_dir)?;

    let temp_file_path = target_dir.join(format!("tokenix_download_{}.tmp", std::process::id()));

    if !quiet {
        println!(
            "Downloading {} ({} MB)...",
            asset_name.cyan(),
            binary_asset.size / (1024 * 1024)
        );
    }

    let mut response = client.get(binary_url).call().with_context(|| {
        format!(
            "Failed to download asset from {}",
            binary_asset.browser_download_url
        )
    })?;

    if !response.status().is_success() {
        anyhow::bail!("Download failed with HTTP {}", response.status());
    }

    let mut temp_file = File::create(&temp_file_path).with_context(|| {
        format!(
            "Failed to create temporary file at {}",
            temp_file_path.display()
        )
    })?;

    let cap = binary_asset.size.min(MAX_BINARY_BYTES);
    let calculated_hash =
        match copy_hashed_capped(response.body_mut().as_reader(), &mut temp_file, cap) {
            Ok(h) => h,
            Err(e) => {
                drop(temp_file);
                let _ = std::fs::remove_file(&temp_file_path);
                return Err(e);
            }
        };
    drop(temp_file);
    if calculated_hash != expected_hash {
        let _ = std::fs::remove_file(&temp_file_path);
        anyhow::bail!(
            "SHA-256 checksum mismatch!\nExpected:   {}\nCalculated: {}",
            expected_hash,
            calculated_hash
        );
    }

    if !quiet {
        println!("{} Checksum verified: {}", "✓".green(), calculated_hash);
        println!("Installing to {}...", target_path.display());
    }

    if let Err(e) = replace_executable(&temp_file_path, target_path) {
        let _ = std::fs::remove_file(&temp_file_path);
        return Err(e);
    }

    Ok(asset_name.to_string())
}

pub fn run_background_check_and_auto_update() -> Result<()> {
    struct CheckLockGuard(Option<PathBuf>);
    impl Drop for CheckLockGuard {
        fn drop(&mut self) {
            if let Some(path) = &self.0 {
                let _ = std::fs::remove_file(path);
            }
        }
    }
    let _lock_guard = CheckLockGuard(check_lock_path());

    if !is_check_enabled() {
        return Ok(());
    }

    let current_version_str = env!("CARGO_PKG_VERSION");
    let current_version = match Version::parse(current_version_str) {
        Some(v) => v,
        None => return Ok(()),
    };

    let api_client = match create_api_client_with_timeout(Duration::from_secs(15)) {
        Ok(c) => c,
        Err(_) => return Ok(()),
    };
    let client = match create_client_with_timeout(Duration::from_secs(45)) {
        Ok(c) => c,
        Err(_) => return Ok(()),
    };

    let release = match fetch_release(&api_client, None) {
        Ok(r) => r,
        Err(_) => {
            // Record the attempt too: offline runs must not respawn the checker
            // on every interactive start while the cache looks stale.
            record_failed_update_check();
            return Ok(());
        }
    };

    let latest_version_str = release.tag_name.trim_start_matches('v');
    let latest_version = match Version::parse(latest_version_str) {
        Some(v) => v,
        None => return Ok(()),
    };

    save_update_cache(&release.tag_name, &release.html_url);

    let is_newer = latest_version > current_version;
    if is_newer && is_auto_install_enabled() {
        let target_path = match resolve_target_path(None) {
            Ok(p) => p,
            Err(_) => return Ok(()),
        };
        // A `cargo run` build resolves to the per-user bin directory for manual
        // updates. Never silently install there from a development executable:
        // the invoked binary would stay old and another installation could be
        // overwritten.
        if std::env::current_exe().is_ok_and(|exe| exe != target_path) {
            return Ok(());
        }
        if download_and_install_release(&client, &release, &target_path, true).is_ok() {
            let updated_cache = UpdateCache {
                last_checked_epoch: SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map(|d| d.as_secs())
                    .unwrap_or(0),
                current_version: latest_version_str.to_string(),
                latest_version: latest_version_str.to_string(),
                release_url: release.html_url,
                auto_install: true,
                auto_install_override: load_update_cache().and_then(|c| c.auto_install_override),
                just_updated: true,
            };
            let _ = save_cache_struct(&updated_cache);
        }
    }

    Ok(())
}

pub struct UpdateOptions {
    pub check: bool,
    pub force: bool,
    pub auto: bool,
    pub enable_auto: bool,
    pub disable_auto: bool,
    pub json: bool,
    pub version: Option<String>,
    pub target_path: Option<PathBuf>,
    pub check_background: bool,
}

pub fn run_update(opts: UpdateOptions) -> Result<()> {
    if opts.check_background {
        return run_background_check_and_auto_update();
    }

    if opts.enable_auto {
        set_auto_install(true)?;
        if opts.json {
            println!("{}", serde_json::json!({ "auto_install": true }));
        } else {
            println!(
                "{} Automatic updates enabled. tokenix will install updates automatically in the background.",
                "✓".green().bold()
            );
        }
        return Ok(());
    }

    if opts.disable_auto {
        set_auto_install(false)?;
        if opts.json {
            println!("{}", serde_json::json!({ "auto_install": false }));
        } else {
            println!("{} Automatic updates disabled.", "✓".green().bold());
        }
        return Ok(());
    }

    let current_version_str = env!("CARGO_PKG_VERSION");
    let current_version = Version::parse(current_version_str)
        .ok_or_else(|| anyhow!("Failed to parse current version '{current_version_str}'"))?;

    let client = create_client()?;
    let api_client = create_api_client_with_timeout(Duration::from_secs(45))?;
    let release = fetch_release(&api_client, opts.version.as_deref())?;

    let latest_version_str = release.tag_name.trim_start_matches('v');
    let latest_version = Version::parse(latest_version_str)
        .ok_or_else(|| anyhow!("Failed to parse release version '{}'", release.tag_name))?;

    save_update_cache(&release.tag_name, &release.html_url);

    let is_newer = latest_version > current_version;
    let should_update = is_newer || opts.force;

    let asset_name = get_target_asset_name()?;
    let target_path = resolve_target_path(opts.target_path)?;

    if opts.json {
        let status = UpdateStatusJson {
            current_version: current_version_str.to_string(),
            latest_version: latest_version_str.to_string(),
            update_available: is_newer,
            release_url: release.html_url.clone(),
            asset_name: asset_name.to_string(),
            target_path: target_path.display().to_string(),
            updated: false,
            auto_install: Some(is_auto_install_enabled()),
        };
        if opts.check || !should_update {
            println!("{}", serde_json::to_string_pretty(&status)?);
            return Ok(());
        }
    }

    if !opts.json {
        println!("Current version: {}", current_version_str.bold());
        println!(
            "Latest release:  {} ({})",
            release.tag_name.bold().green(),
            release.html_url
        );
        if is_auto_install_enabled() {
            println!("Auto-update:     {}", "enabled".green());
        }
    }

    if opts.check {
        if is_newer {
            if !opts.json {
                println!(
                    "{} Update available: {} -> {}. Run 'tokenix update' to upgrade.",
                    "✓".green(),
                    current_version_str,
                    release.tag_name.bold()
                );
            }
        } else if !opts.json {
            println!("{} tokenix is already up to date.", "✓".green());
        }
        return Ok(());
    }

    if opts.auto && !should_update {
        if !opts.json {
            println!("{} tokenix is already up to date.", "✓".green());
        }
        return Ok(());
    }

    if !should_update {
        if !opts.json {
            println!(
                "{} tokenix is already up to date. Use '--force' to reinstall.",
                "✓".green()
            );
        }
        return Ok(());
    }

    let installed_asset = download_and_install_release(&client, &release, &target_path, opts.json)?;

    if opts.json {
        let status = UpdateStatusJson {
            current_version: current_version_str.to_string(),
            latest_version: latest_version_str.to_string(),
            update_available: false,
            release_url: release.html_url,
            asset_name: installed_asset,
            target_path: target_path.display().to_string(),
            updated: true,
            auto_install: Some(is_auto_install_enabled()),
        };
        println!("{}", serde_json::to_string_pretty(&status)?);
    } else {
        println!(
            "{} Successfully updated tokenix to {} at {}",
            "✓".green().bold(),
            release.tag_name.bold(),
            target_path.display()
        );
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prerelease_numbers_compare_by_value() {
        assert!(cmp_prerelease("rc.10", "rc.9") == std::cmp::Ordering::Greater);
        assert!(cmp_prerelease("alpha", "beta") == std::cmp::Ordering::Less);
        assert!(cmp_prerelease("rc.1", "rc.1.1") == std::cmp::Ordering::Less);
    }

    #[test]
    fn oversized_checksum_body_is_rejected() {
        let ok = [b'a'; 100];
        assert!(read_text_capped(&ok[..], 100).is_ok());
        let big = [b'a'; 101];
        assert!(read_text_capped(&big[..], 100).is_err());
    }

    #[test]
    fn download_beyond_declared_size_is_rejected() {
        let data = vec![7u8; 1000];
        let mut sink = Vec::new();
        assert!(copy_hashed_capped(&data[..], &mut sink, 999).is_err());
        let mut sink = Vec::new();
        let hash = copy_hashed_capped(&data[..], &mut sink, 1000).unwrap();
        assert_eq!(sink, data);
        assert_eq!(hash.len(), 64);
    }

    #[test]
    fn test_version_parse_and_compare() {
        let v1 = Version::parse("0.64.0").unwrap();
        let v2 = Version::parse("v0.64.1").unwrap();
        let v3 = Version::parse("0.65.0-rc1").unwrap();
        let v4 = Version::parse("v0.65.0").unwrap();

        assert!(v2 > v1);
        assert!(v3 > v2);
        assert!(v4 > v3);
        assert_eq!(v1, Version::parse("v0.64.0").unwrap());
    }

    #[test]
    fn test_parse_sha256sums() {
        let sample = r#"
# Checksums for tokenix release
90cc3cbc08dd5198bea161c08c9774e5ed33329ee05e863e9b6e1b5504cd42f8  tokenix-linux-aarch64
9e3611f841691188274ef6a94906720d61f6f14b8bed686d66f1f66905f13e0d  tokenix-linux-x86_64
bc0f1a0cb0050f79d6cbc336521d759aaf080fa8095ea2a32e49425d6ce7ddde *tokenix-windows-x86_64.exe
"#;
        assert_eq!(
            parse_sha256sums(sample, "tokenix-linux-x86_64"),
            Some("9e3611f841691188274ef6a94906720d61f6f14b8bed686d66f1f66905f13e0d".to_string())
        );
        assert_eq!(
            parse_sha256sums(sample, "tokenix-windows-x86_64.exe"),
            Some("bc0f1a0cb0050f79d6cbc336521d759aaf080fa8095ea2a32e49425d6ce7ddde".to_string())
        );
        assert_eq!(parse_sha256sums(sample, "non-existent"), None);
    }

    /// A one-shot HTTP server on localhost. Returns its URL and a channel that
    /// yields the raw request it received, or `None` if nothing connected.
    fn serve_once(response: String) -> (String, std::sync::mpsc::Receiver<Option<String>>) {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let deadline = std::time::Instant::now() + Duration::from_secs(2);
            loop {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        stream.set_nonblocking(false).unwrap();
                        let mut buf = [0u8; 4096];
                        let n = stream.read(&mut buf).unwrap_or(0);
                        let _ = stream.write_all(response.as_bytes());
                        let _ = tx.send(Some(String::from_utf8_lossy(&buf[..n]).into_owned()));
                        return;
                    }
                    Err(_) if std::time::Instant::now() < deadline => {
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    Err(_) => {
                        let _ = tx.send(None);
                        return;
                    }
                }
            }
        });
        (url, rx)
    }

    const OK_EMPTY: &str = "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}";

    #[test]
    fn github_token_is_only_attached_to_the_api_request() {
        let api_client = create_api_client_with_timeout(Duration::from_secs(5)).unwrap();
        let asset_client = create_client_with_timeout(Duration::from_secs(5)).unwrap();

        let (api_url, api_seen) = serve_once(OK_EMPTY.to_string());
        github_api_request(&api_client, &api_url, Some("test-token"))
            .call()
            .unwrap();
        let api_request = api_seen
            .recv()
            .unwrap()
            .expect("api request")
            .to_lowercase();
        assert!(
            api_request.contains("authorization: bearer test-token"),
            "{api_request}"
        );

        let (asset_url, asset_seen) = serve_once(OK_EMPTY.to_string());
        asset_client.get(asset_url.as_str()).call().unwrap();
        let asset_request = asset_seen
            .recv()
            .unwrap()
            .expect("asset request")
            .to_lowercase();
        assert!(!asset_request.contains("authorization"), "{asset_request}");
    }

    #[test]
    fn the_api_client_never_follows_a_redirect_with_its_token() {
        let (elsewhere, elsewhere_seen) = serve_once(OK_EMPTY.to_string());
        let (api_url, _) = serve_once(format!(
            "HTTP/1.1 302 Found\r\nLocation: {elsewhere}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        ));
        let api_client = create_api_client_with_timeout(Duration::from_secs(5)).unwrap();
        // Either an error or the bare 302 is fine; reaching the other origin is not.
        let _ = github_api_request(&api_client, &api_url, Some("test-token")).call();
        assert!(
            elsewhere_seen.recv().unwrap().is_none(),
            "the redirect target was contacted"
        );
    }

    #[test]
    fn release_asset_urls_are_limited_to_this_repositories_https_release() {
        let release = GithubRelease {
            tag_name: "v1.0.0".to_string(),
            html_url: String::new(),
            assets: Vec::new(),
        };
        let mut asset = ReleaseAsset {
            name: "tokenix-windows-x86_64.exe".to_string(),
            browser_download_url: "https://github.com/juninmd/tokenix/releases/download/v1.0.0/tokenix-windows-x86_64.exe".to_string(),
            size: 1,
        };
        assert!(verified_release_asset_url(&release, &asset).is_ok());
        for bad in [
            "http://github.com/juninmd/tokenix/releases/download/v1.0.0/tokenix-windows-x86_64.exe",
            "https://example.com/juninmd/tokenix/releases/download/v1.0.0/tokenix-windows-x86_64.exe",
            "https://github.com/other/tokenix/releases/download/v1.0.0/tokenix-windows-x86_64.exe",
            "https://github.com/juninmd/tokenix/releases/download/v1.0.0/tokenix-windows-x86_64.exe?token=secret",
        ] {
            asset.browser_download_url = bad.to_string();
            assert!(verified_release_asset_url(&release, &asset).is_err(), "{bad}");
        }
    }

    #[test]
    fn test_target_asset_name() {
        let asset = get_target_asset_name();
        assert!(asset.is_ok());
        let name = asset.unwrap();
        assert!(name.starts_with("tokenix-"));
    }

    #[test]
    fn test_update_cache_roundtrip() {
        let cache = UpdateCache {
            last_checked_epoch: 123456789,
            current_version: "0.64.0".to_string(),
            latest_version: "0.65.0".to_string(),
            release_url: "https://github.com/juninmd/tokenix/releases/tag/v0.65.0".to_string(),
            auto_install: true,
            auto_install_override: None,
            just_updated: false,
        };
        let serialized = serde_json::to_string(&cache).unwrap();
        let deserialized: UpdateCache = serde_json::from_str(&serialized).unwrap();
        assert_eq!(deserialized.current_version, "0.64.0");
        assert_eq!(deserialized.latest_version, "0.65.0");
        assert!(deserialized.auto_install);
    }

    #[test]
    fn test_update_config_parse() {
        let toml_str = r#"
            check = false
            auto_install = true
            interval_hours = 12
        "#;
        let cfg: crate::chunker::UpdateConfig = toml::from_str(toml_str).unwrap();
        assert_eq!(cfg.check, Some(false));
        assert_eq!(cfg.auto_install, Some(true));
        assert_eq!(cfg.interval_hours, Some(12));
    }

    #[test]
    fn test_check_interval_calculation() {
        let interval = check_interval_secs();
        // default is 24 hours = 86400 secs
        assert!(interval >= 3600);
    }

    #[test]
    fn windows_swap_reports_backup_path_when_rollback_fails() {
        let target = Path::new("/install/tokenix.exe");
        let old = Path::new("/install/tokenix.exe.old.42");
        let temp = Path::new("/install/tokenix_download_42.tmp");
        let mut calls = 0;
        let err = swap_with_backup_rename(temp, target, old, |_, _| {
            calls += 1;
            match calls {
                2 => Err(std::io::Error::other("target locked")),
                3 => Err(std::io::Error::other("backup locked")),
                _ => Ok(()),
            }
        })
        .unwrap_err();
        let msg = format!("{err:#}");
        assert!(msg.contains("target locked"), "{msg}");
        assert!(msg.contains("backup locked"), "{msg}");
        assert!(msg.contains("/install/tokenix.exe.old.42"), "{msg}");
        assert!(msg.contains("/install/tokenix.exe"), "{msg}");
    }

    #[test]
    fn windows_swap_restores_previous_binary_when_move_fails() {
        let dir = std::env::temp_dir().join(format!("tokenix-swap-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let target = dir.join("tokenix.exe");
        let old = dir.join("tokenix.exe.old.test");
        let temp = dir.join("missing-download.tmp");
        std::fs::write(&target, b"old-binary").unwrap();

        let err = swap_with_backup(&temp, &target, &old).unwrap_err();
        let msg = format!("{err:#}");
        assert!(msg.contains("previous binary restored"), "{msg}");
        assert_eq!(std::fs::read(&target).unwrap(), b"old-binary");
        assert!(!old.exists());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
