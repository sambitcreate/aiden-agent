//! port-of: scripts/prepare-linux-update-feed.test.mjs
//!
//! The Linux update feed the release pipeline writes and verification reads
//! (`scripts/prepare-linux-update-feed.mjs`). Each architecture pins its exact AppImage, DEB and
//! RPM bytes; the AppImage also stays in the legacy top-level fields older builds read.

use std::cmp::Ordering;
use std::io::Read;
use std::path::{Path, PathBuf};

use aiden_core::Platform;
use base64::Engine;
use sha2::{Digest, Sha512};

use crate::normalize_app_update_version_str;

/// The canonical GitHub Releases feed URL shipped in release `app-update.yml`.
pub const AIDEN_UPDATE_FEED_URL: &str = "https://github.com/sambitcreate/aiden-agent/releases/latest/download";

/// Maximum update asset size accepted by the updater (1 GiB, matching `aiden-package-install.sh`).
pub const MAX_UPDATE_ASSET_BYTES: u64 = 1_073_741_824;

/// A feed could not be prepared, parsed, or verified.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum FeedError {
    /// The architecture, version, config, or feed content is not valid.
    #[error("{0}")]
    Invalid(&'static str),
    /// A filesystem operation failed.
    #[error("{0}")]
    Io(String),
    /// An asset is not a regular, nonempty, non-symlink file.
    #[error("Linux update asset must be a nonempty regular file.")]
    NotRegular,
    /// The existing feed does not match the assets.
    #[error("Linux update feed does not match its release asset.")]
    Mismatch,
    /// The existing feed is not a regular file.
    #[error("Linux update feed must be a regular file.")]
    FeedNotRegular,
    /// The downloaded asset failed SHA-512 or size verification.
    #[error("Update asset failed integrity verification.")]
    IntegrityMismatch,
}

impl From<std::io::Error> for FeedError {
    fn from(error: std::io::Error) -> Self {
        if error.kind() == std::io::ErrorKind::NotFound {
            return Self::Io("ENOENT: no such file or directory".to_owned());
        }
        Self::Io(error.to_string())
    }
}

/// Release asset names per format; each architecture keeps its own feed.
pub fn linux_update_asset_names(arch: &str, version: &str) -> [String; 3] {
    let x64 = arch == "x64";
    [
        format!("Aiden-Agent-{version}-{}-linux.AppImage", if x64 { "x86_64" } else { "arm64" }),
        format!("Aiden-Agent-{version}-{}-linux.deb", if x64 { "amd64" } else { "arm64" }),
        format!("Aiden-Agent-{version}-{}-linux.rpm", if x64 { "x86_64" } else { "aarch64" }),
    ]
}

fn is_stable_version(version: &str) -> bool {
    let parts: Vec<&str> = version.split('.').collect();
    parts.len() == 3 && parts.iter().all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
}

fn sha512(path: &Path) -> Result<(String, u64), FeedError> {
    let mut file = std::fs::File::open(path)?;
    let mut hash = Sha512::new();
    let mut buffer = vec![0u8; 1024 * 1024];
    let mut size = 0u64;
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hash.update(&buffer[..read]);
        size += read as u64;
    }
    Ok((base64::engine::general_purpose::STANDARD.encode(hash.finalize()), size))
}

fn describe_asset(root: &Path, name: &str) -> Result<(String, String, u64), FeedError> {
    let asset = root.join(name);
    let metadata = std::fs::symlink_metadata(&asset)?;
    if !metadata.file_type().is_file() || metadata.file_type().is_symlink() || metadata.len() == 0 {
        return Err(FeedError::NotRegular);
    }
    if std::fs::canonicalize(&asset)? != asset {
        return Err(FeedError::NotRegular);
    }
    let (sha512, size) = sha512(&asset)?;
    Ok((name.to_owned(), sha512, size))
}

/// `prepareLinuxUpdateFeed`: write (or with `verify` compare) the architecture's feed.
pub fn prepare_linux_update_feed(
    directory: &Path,
    arch: &str,
    version: &str,
    verify: bool,
) -> Result<PathBuf, FeedError> {
    if !matches!(arch, "x64" | "arm64") {
        return Err(FeedError::Invalid("Expected a supported Linux architecture and stable release version."));
    }
    if !is_stable_version(version) {
        return Err(FeedError::Invalid("Expected a supported Linux architecture and stable release version."));
    }
    let root = std::fs::canonicalize(directory)?;
    let mut assets = Vec::new();
    for name in linux_update_asset_names(arch, version) {
        assets.push(describe_asset(&root, &name)?);
    }
    let app_image = &assets[0];
    let mut contents = format!("version: {version}\nfiles:\n");
    for (name, sha512, size) in &assets {
        contents.push_str(&format!("  - url: {name}\n    sha512: {sha512}\n    size: {size}\n"));
    }
    contents.push_str(&format!("path: {}\nsha512: {}\n", app_image.0, app_image.1));
    let feed = root.join(if arch == "x64" { "latest-linux.yml" } else { "latest-linux-arm64.yml" });
    match std::fs::symlink_metadata(&feed) {
        Ok(metadata) => {
            if !metadata.file_type().is_file() || metadata.file_type().is_symlink() {
                return Err(FeedError::FeedNotRegular);
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound && !verify => {}
        Err(error) => return Err(FeedError::Io(error.to_string())),
    }
    if verify {
        if std::fs::read_to_string(&feed)? != contents {
            return Err(FeedError::Mismatch);
        }
    } else {
        std::fs::write(&feed, contents)?;
    }
    Ok(feed)
}

/// The release asset name for macOS ZIP updates (`package.json` `build.mac.artifactName`).
pub fn mac_update_zip_name(arch: &str, version: &str) -> String {
    format!("Aiden-Agent-{version}-{arch}-mac.zip")
}

/// Write (or verify) `latest-mac.yml` matching `scripts/run-macos-distribution.mjs`.
pub fn prepare_mac_update_feed(
    directory: &Path,
    arch: &str,
    version: &str,
    verify: bool,
) -> Result<PathBuf, FeedError> {
    if !matches!(arch, "arm64" | "x64" | "universal") || !is_stable_version(version) {
        return Err(FeedError::Invalid("Expected a supported macOS architecture and stable release version."));
    }
    let root = std::fs::canonicalize(directory)?;
    let zip_name = mac_update_zip_name(arch, version);
    let (name, digest, size) = describe_asset(&root, &zip_name)?;
    let contents = format!(
        "version: {version}\nfiles:\n  - url: {name}\n    sha512: {digest}\n    size: {size}\npath: {name}\nsha512: {digest}\n"
    );
    let feed = root.join("latest-mac.yml");
    match std::fs::symlink_metadata(&feed) {
        Ok(metadata) => {
            if !metadata.file_type().is_file() || metadata.file_type().is_symlink() {
                return Err(FeedError::FeedNotRegular);
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound && !verify => {}
        Err(error) => return Err(FeedError::Io(error.to_string())),
    }
    if verify {
        if std::fs::read_to_string(&feed)? != contents {
            return Err(FeedError::Mismatch);
        }
    } else {
        std::fs::write(&feed, contents)?;
    }
    Ok(feed)
}

/// Provider declared in `app-update.yml`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AppUpdateProvider {
    /// `provider: generic` with an explicit release feed base URL.
    Generic {
        /// Base URL without trailing slash.
        url: String,
    },
    /// `provider: github` with repository owner and name.
    GitHub {
        /// Repository owner.
        owner: String,
        /// Repository name.
        repo: String,
    },
}

/// Parsed `app-update.yml` configuration embedded in a packaged build.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppUpdateConfig {
    /// Configured provider.
    pub provider: AppUpdateProvider,
    /// Resolved release feed base URL (no trailing slash).
    pub feed_base_url: String,
    /// Optional release channel (e.g. `latest`).
    pub channel: Option<String>,
    /// Optional updater cache folder name.
    pub updater_cache_dir_name: Option<String>,
}

/// One release asset entry in `latest-mac.yml` or `latest-linux*.yml`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateFeedFile {
    /// Relative release asset filename (no path separators or traversal).
    pub url: String,
    /// Standard base64 SHA-512 digest (88 characters ending in `==`).
    pub sha512: String,
    /// Exact asset byte length.
    pub size: u64,
}

/// Parsed update feed metadata (`latest-mac.yml` / `latest-linux.yml` / `latest-linux-arm64.yml`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedUpdateFeed {
    /// Normalized semantic version announced by the feed.
    pub version: String,
    /// Assets listed in `files:`.
    pub files: Vec<UpdateFeedFile>,
    /// Legacy top-level `path:`.
    pub path: Option<String>,
    /// Legacy top-level `sha512:`.
    pub sha512: Option<String>,
    /// Optional ISO-8601 `releaseDate:`.
    pub release_date: Option<String>,
}

/// Target installer format to select from a parsed update feed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateAssetTarget {
    /// macOS ZIP bundle archive (`Aiden-Agent-<v>-<arch>-mac.zip`).
    MacZip {
        /// Target macOS architecture (`arm64`, `x64`, `universal`).
        arch: String,
    },
    /// Linux AppImage.
    LinuxAppImage,
    /// Linux Debian/Ubuntu `.deb`.
    LinuxDeb,
    /// Linux Fedora/RHEL `.rpm`.
    LinuxRpm,
}

/// Feed filename for `(platform, arch)` matching Electron's release layout.
pub fn feed_filename_for(platform: Platform, arch: &str) -> Option<&'static str> {
    match platform {
        Platform::MacOs => Some("latest-mac.yml"),
        Platform::Linux => match arch {
            "x64" | "x86_64" => Some("latest-linux.yml"),
            "arm64" | "aarch64" => Some("latest-linux-arm64.yml"),
            _ => None,
        },
        _ => None,
    }
}

/// Strip query strings from `http(s)://` URLs and cap length at 1,000 chars (`safeUpdaterError`).
pub fn redact_url_for_log(text: &str) -> String {
    let mut out = String::with_capacity(text.len().min(1_000));
    let mut rest = text;
    while !rest.is_empty() {
        let next_http = rest.find("http://");
        let next_https = rest.find("https://");
        let start = match (next_http, next_https) {
            (Some(a), Some(b)) => a.min(b),
            (Some(a), None) => a,
            (None, Some(b)) => b,
            (None, None) => {
                out.push_str(rest);
                break;
            }
        };
        out.push_str(&rest[..start]);
        let url_part = &rest[start..];
        let end = url_part.find(|c: char| c.is_whitespace() || c == ')').unwrap_or(url_part.len());
        let candidate = &url_part[..end];
        if let Some((base, _query)) = candidate.split_once('?') {
            out.push_str(base);
            out.push_str("?[redacted]");
        } else {
            out.push_str(candidate);
        }
        rest = &url_part[end..];
    }
    out.chars().take(1_000).collect()
}

fn has_control_chars(value: &str) -> bool {
    value.chars().any(|c| (c as u32) < 32 || c as u32 == 127)
}

fn unquote_yaml_scalar(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let unquoted = if trimmed.len() >= 2 && trimmed.starts_with('\'') && trimmed.ends_with('\'') {
        trimmed[1..trimmed.len() - 1].replace("''", "'")
    } else if trimmed.len() >= 2 && trimmed.starts_with('"') && trimmed.ends_with('"') {
        trimmed[1..trimmed.len() - 1].to_owned()
    } else {
        trimmed.to_owned()
    };
    if unquoted.is_empty() || has_control_chars(&unquoted) {
        return None;
    }
    Some(unquoted)
}

fn is_valid_base64_sha512(value: &str) -> bool {
    value.len() == 88
        && value.ends_with("==")
        && value[..86].bytes().all(|b| b.is_ascii_alphanumeric() || b == b'+' || b == b'/')
}

fn is_safe_asset_filename(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 255
        && !name.starts_with('.')
        && !name.contains("..")
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

fn is_safe_repo_slug(slug: &str) -> bool {
    !slug.is_empty()
        && slug.len() <= 100
        && slug.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

fn is_loopback_http_url(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("http://") else {
        return false;
    };
    let authority = rest.split('/').next().unwrap_or("");
    if authority.contains('@') {
        return false;
    }
    authority.starts_with("127.0.0.1:")
        || authority == "127.0.0.1"
        || authority.starts_with("[::1]:")
        || authority == "[::1]"
        || authority.starts_with("localhost:")
        || authority == "localhost"
}

fn validate_feed_base_url(url: &str, allow_loopback: bool) -> Result<String, FeedError> {
    if url.is_empty()
        || url.len() > 2_048
        || has_control_chars(url)
        || url.chars().any(char::is_whitespace)
        || url.contains('?')
        || url.contains('#')
        || url.contains('\\')
    {
        return Err(FeedError::Invalid("Update feed URL is invalid."));
    }
    let normalized = url.trim_end_matches('/');
    if let Some(rest) = normalized.strip_prefix("https://") {
        let authority = rest.split('/').next().unwrap_or("");
        if authority.is_empty() || authority.contains('@') {
            return Err(FeedError::Invalid("Update feed URL must not include credentials."));
        }
        // Only fixed GitHub release endpoints are permitted in production configs.
        let host = authority.split(':').next().unwrap_or("");
        if !host.eq_ignore_ascii_case("github.com") {
            return Err(FeedError::Invalid("Update feed URL must point to github.com."));
        }
        return Ok(normalized.to_owned());
    }
    if allow_loopback && is_loopback_http_url(normalized) {
        return Ok(normalized.to_owned());
    }
    Err(FeedError::Invalid("Update feed URL must use https://github.com."))
}

/// Parse an `app-update.yml` configuration file (generic or github provider).
pub fn parse_app_update_config(yaml: &str, allow_loopback: bool) -> Result<AppUpdateConfig, FeedError> {
    if yaml.is_empty() || yaml.len() > 65_536 {
        return Err(FeedError::Invalid("app-update.yml is empty or exceeds size limit."));
    }
    let mut provider: Option<String> = None;
    let mut url: Option<String> = None;
    let mut owner: Option<String> = None;
    let mut repo: Option<String> = None;
    let mut channel: Option<String> = None;
    let mut cache_dir: Option<String> = None;

    for raw_line in yaml.lines() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if raw_line.starts_with(' ') || raw_line.starts_with('\t') {
            continue;
        }
        let Some((key, val)) = trimmed.split_once(':') else {
            return Err(FeedError::Invalid("Malformed line in app-update.yml."));
        };
        let key = key.trim();
        let Some(value) = unquote_yaml_scalar(val) else {
            continue;
        };
        match key {
            "provider" => {
                if provider.is_some() {
                    return Err(FeedError::Invalid("Duplicate provider in app-update.yml."));
                }
                provider = Some(value);
            }
            "url" => {
                if url.is_some() {
                    return Err(FeedError::Invalid("Duplicate url in app-update.yml."));
                }
                url = Some(value);
            }
            "owner" => {
                if owner.is_some() {
                    return Err(FeedError::Invalid("Duplicate owner in app-update.yml."));
                }
                owner = Some(value);
            }
            "repo" => {
                if repo.is_some() {
                    return Err(FeedError::Invalid("Duplicate repo in app-update.yml."));
                }
                repo = Some(value);
            }
            "channel" => channel = Some(value),
            "updaterCacheDirName" => cache_dir = Some(value),
            _ => {}
        }
    }

    match provider.as_deref() {
        Some("generic") => {
            let raw_url = url.ok_or(FeedError::Invalid("Generic app-update.yml is missing url."))?;
            let feed_base_url = validate_feed_base_url(&raw_url, allow_loopback)?;
            Ok(AppUpdateConfig {
                provider: AppUpdateProvider::Generic { url: feed_base_url.clone() },
                feed_base_url,
                channel,
                updater_cache_dir_name: cache_dir,
            })
        }
        Some("github") => {
            let owner = owner.ok_or(FeedError::Invalid("GitHub app-update.yml is missing owner."))?;
            let repo = repo.ok_or(FeedError::Invalid("GitHub app-update.yml is missing repo."))?;
            if !is_safe_repo_slug(&owner) || !is_safe_repo_slug(&repo) {
                return Err(FeedError::Invalid("GitHub app-update.yml owner/repo is invalid."));
            }
            let feed_base_url = format!("https://github.com/{owner}/{repo}/releases/latest/download");
            Ok(AppUpdateConfig {
                provider: AppUpdateProvider::GitHub { owner, repo },
                feed_base_url,
                channel,
                updater_cache_dir_name: cache_dir,
            })
        }
        _ => Err(FeedError::Invalid("Unsupported update provider in app-update.yml.")),
    }
}

/// Read and parse `app-update.yml` from disk, rejecting symlinks and oversized files.
pub fn read_app_update_config(path: &Path, allow_loopback: bool) -> Result<AppUpdateConfig, FeedError> {
    let meta = std::fs::symlink_metadata(path)?;
    if !meta.file_type().is_file() || meta.file_type().is_symlink() || meta.len() == 0 || meta.len() > 65_536 {
        return Err(FeedError::FeedNotRegular);
    }
    let text = std::fs::read_to_string(path)?;
    parse_app_update_config(&text, allow_loopback)
}

#[derive(Default)]
struct PartialFeedFile {
    url: Option<String>,
    sha512: Option<String>,
    size: Option<u64>,
}

impl PartialFeedFile {
    fn is_empty(&self) -> bool {
        self.url.is_none() && self.sha512.is_none() && self.size.is_none()
    }

    fn finish(self) -> Result<UpdateFeedFile, FeedError> {
        let url = self.url.ok_or(FeedError::Invalid("Feed file entry is missing url."))?;
        let sha512 = self.sha512.ok_or(FeedError::Invalid("Feed file entry is missing sha512."))?;
        let size = self.size.ok_or(FeedError::Invalid("Feed file entry is missing size."))?;
        if !is_safe_asset_filename(&url) {
            return Err(FeedError::Invalid("Feed asset filename is unsafe."));
        }
        if !is_valid_base64_sha512(&sha512) {
            return Err(FeedError::Invalid("Feed asset sha512 is invalid."));
        }
        if size == 0 || size > MAX_UPDATE_ASSET_BYTES {
            return Err(FeedError::Invalid("Feed asset size is out of bounds."));
        }
        Ok(UpdateFeedFile { url, sha512, size })
    }
}

/// Parse an electron-builder update feed YAML (`latest-mac.yml`, `latest-linux.yml`, `latest-linux-arm64.yml`).
pub fn parse_update_feed(yaml: &str) -> Result<ParsedUpdateFeed, FeedError> {
    if yaml.is_empty() || yaml.len() > 262_144 {
        return Err(FeedError::Invalid("Update feed is empty or exceeds size limit."));
    }
    let mut version: Option<String> = None;
    let mut files: Vec<UpdateFeedFile> = Vec::new();
    let mut current: Option<PartialFeedFile> = None;
    let mut in_files = false;
    let mut legacy_path: Option<String> = None;
    let mut legacy_sha512: Option<String> = None;
    let mut release_date: Option<String> = None;

    for raw_line in yaml.lines() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let indented = raw_line.starts_with(' ') || raw_line.starts_with('\t');
        if !indented {
            if let Some(entry) = current.take() {
                files.push(entry.finish()?);
            }
            in_files = false;
            let Some((key, val)) = trimmed.split_once(':') else {
                return Err(FeedError::Invalid("Malformed top-level line in update feed."));
            };
            match key.trim() {
                "version" => {
                    if version.is_some() {
                        return Err(FeedError::Invalid("Duplicate version in update feed."));
                    }
                    let raw = unquote_yaml_scalar(val).ok_or(FeedError::Invalid("Invalid version in update feed."))?;
                    let normalized = normalize_app_update_version_str(&raw)
                        .ok_or(FeedError::Invalid("Non-semantic version in update feed."))?;
                    version = Some(normalized);
                }
                "files" => {
                    in_files = true;
                }
                "path" => {
                    if legacy_path.is_some() {
                        return Err(FeedError::Invalid("Duplicate path in update feed."));
                    }
                    let p = unquote_yaml_scalar(val).ok_or(FeedError::Invalid("Invalid path in update feed."))?;
                    if !is_safe_asset_filename(&p) {
                        return Err(FeedError::Invalid("Unsafe legacy path in update feed."));
                    }
                    legacy_path = Some(p);
                }
                "sha512" => {
                    if legacy_sha512.is_some() {
                        return Err(FeedError::Invalid("Duplicate sha512 in update feed."));
                    }
                    let s = unquote_yaml_scalar(val).ok_or(FeedError::Invalid("Invalid sha512 in update feed."))?;
                    if !is_valid_base64_sha512(&s) {
                        return Err(FeedError::Invalid("Invalid legacy sha512 in update feed."));
                    }
                    legacy_sha512 = Some(s);
                }
                "releaseDate" => {
                    release_date = unquote_yaml_scalar(val);
                }
                _ => {}
            }
            continue;
        }

        if !in_files {
            continue;
        }
        let (starts_item, pair_text) = match trimmed.strip_prefix('-') {
            Some(after_dash) => (true, after_dash.trim()),
            None => (false, trimmed),
        };
        if starts_item {
            if let Some(entry) = current.take()
                && !entry.is_empty()
            {
                files.push(entry.finish()?);
            }
            current = Some(PartialFeedFile::default());
        }
        if pair_text.is_empty() {
            continue;
        }
        let Some((key, val)) = pair_text.split_once(':') else {
            return Err(FeedError::Invalid("Malformed file field in update feed."));
        };
        let entry = current.get_or_insert_with(PartialFeedFile::default);
        match key.trim() {
            "url" => {
                if entry.url.is_some() {
                    return Err(FeedError::Invalid("Duplicate url in feed file entry."));
                }
                entry.url = unquote_yaml_scalar(val);
            }
            "sha512" => {
                if entry.sha512.is_some() {
                    return Err(FeedError::Invalid("Duplicate sha512 in feed file entry."));
                }
                entry.sha512 = unquote_yaml_scalar(val);
            }
            "size" => {
                if entry.size.is_some() {
                    return Err(FeedError::Invalid("Duplicate size in feed file entry."));
                }
                let raw = unquote_yaml_scalar(val).ok_or(FeedError::Invalid("Invalid size in feed file entry."))?;
                let parsed: u64 =
                    raw.parse().map_err(|_| FeedError::Invalid("Non-integer size in feed file entry."))?;
                entry.size = Some(parsed);
            }
            _ => {}
        }
    }
    if let Some(entry) = current.take()
        && !entry.is_empty()
    {
        files.push(entry.finish()?);
    }

    let version = version.ok_or(FeedError::Invalid("Update feed is missing version."))?;
    if files.is_empty() {
        return Err(FeedError::Invalid("Update feed contains no release files."));
    }
    Ok(ParsedUpdateFeed { version, files, path: legacy_path, sha512: legacy_sha512, release_date })
}

/// Select the exact release asset for `target` from a parsed update feed.
pub fn select_feed_asset(feed: &ParsedUpdateFeed, target: &UpdateAssetTarget) -> Option<UpdateFeedFile> {
    match target {
        UpdateAssetTarget::MacZip { arch } => {
            let zips: Vec<&UpdateFeedFile> = feed.files.iter().filter(|f| f.url.ends_with(".zip")).collect();
            if zips.is_empty() {
                return None;
            }
            let arch_needles: &[&str] = match arch.as_str() {
                "arm64" | "aarch64" => &["-arm64-", "-aarch64-"],
                "x64" | "x86_64" => &["-x64-", "-x86_64-"],
                other => {
                    let needle = format!("-{other}-");
                    if let Some(exact) = zips.iter().find(|f| f.url.contains(&needle)) {
                        return Some((*exact).clone());
                    }
                    return zips.iter().find(|f| f.url.contains("-universal-")).map(|f| (*f).clone());
                }
            };
            if let Some(exact) = zips.iter().find(|f| arch_needles.iter().any(|n| f.url.contains(n))) {
                return Some((*exact).clone());
            }
            zips.iter().find(|f| f.url.contains("-universal-")).map(|f| (*f).clone())
        }
        UpdateAssetTarget::LinuxAppImage => feed.files.iter().find(|f| f.url.ends_with(".AppImage")).cloned(),
        UpdateAssetTarget::LinuxDeb => feed.files.iter().find(|f| f.url.ends_with(".deb")).cloned(),
        UpdateAssetTarget::LinuxRpm => feed.files.iter().find(|f| f.url.ends_with(".rpm")).cloned(),
    }
}

#[derive(Debug, PartialEq, Eq)]
struct ParsedSemver<'a> {
    major: u64,
    minor: u64,
    patch: u64,
    prerelease: Vec<&'a str>,
}

fn parse_semver(version: &str) -> Option<ParsedSemver<'_>> {
    let trimmed = version.trim();
    normalize_app_update_version_str(trimmed)?;
    let without_build = trimmed.split('+').next()?;
    let (core, pre) = match without_build.split_once('-') {
        Some((core, pre)) => (core, Some(pre)),
        None => (without_build, None),
    };
    let mut nums = core.split('.');
    let major: u64 = nums.next()?.parse().ok()?;
    let minor: u64 = nums.next()?.parse().ok()?;
    let patch: u64 = nums.next()?.parse().ok()?;
    if nums.next().is_some() {
        return None;
    }
    let prerelease = match pre {
        Some(pre) => pre.split('.').collect(),
        None => Vec::new(),
    };
    Some(ParsedSemver { major, minor, patch, prerelease })
}

fn compare_prerelease_id(a: &str, b: &str) -> Ordering {
    match (a.parse::<u64>(), b.parse::<u64>()) {
        (Ok(na), Ok(nb)) => na.cmp(&nb),
        (Ok(_), Err(_)) => Ordering::Less,
        (Err(_), Ok(_)) => Ordering::Greater,
        (Err(_), Err(_)) => a.cmp(b),
    }
}

/// Compare two semantic versions according to SemVer 2.0.0.
pub fn compare_semver(a: &str, b: &str) -> Option<Ordering> {
    let left = parse_semver(a)?;
    let right = parse_semver(b)?;
    let core = (left.major, left.minor, left.patch).cmp(&(right.major, right.minor, right.patch));
    if core != Ordering::Equal {
        return Some(core);
    }
    match (left.prerelease.is_empty(), right.prerelease.is_empty()) {
        (true, true) => Some(Ordering::Equal),
        (true, false) => Some(Ordering::Greater),
        (false, true) => Some(Ordering::Less),
        (false, false) => {
            for (l, r) in left.prerelease.iter().zip(right.prerelease.iter()) {
                let ord = compare_prerelease_id(l, r);
                if ord != Ordering::Equal {
                    return Some(ord);
                }
            }
            Some(left.prerelease.len().cmp(&right.prerelease.len()))
        }
    }
}

/// Whether `candidate` is strictly newer than `current` (honoring `allow_prerelease`).
pub fn is_newer_version(current: &str, candidate: &str, allow_prerelease: bool) -> bool {
    let Some(parsed_candidate) = parse_semver(candidate) else {
        return false;
    };
    if !allow_prerelease && !parsed_candidate.prerelease.is_empty() {
        return false;
    }
    compare_semver(candidate, current) == Some(Ordering::Greater)
}

/// Verify a regular non-symlink file matches both exact `expected_size` and base64 `expected_sha512`.
pub fn verify_file_sha512_and_size(path: &Path, expected_sha512: &str, expected_size: u64) -> Result<(), FeedError> {
    if !is_valid_base64_sha512(expected_sha512) || expected_size == 0 || expected_size > MAX_UPDATE_ASSET_BYTES {
        return Err(FeedError::Invalid("Invalid expected asset digest or size."));
    }
    let meta = std::fs::symlink_metadata(path)?;
    if !meta.file_type().is_file() || meta.file_type().is_symlink() || meta.len() != expected_size {
        return Err(FeedError::IntegrityMismatch);
    }
    let (actual_sha512, actual_size) = sha512(path)?;
    if actual_size != expected_size || actual_sha512 != expected_sha512 {
        return Err(FeedError::IntegrityMismatch);
    }
    Ok(())
}
