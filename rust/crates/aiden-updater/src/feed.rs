//! port-of: scripts/prepare-linux-update-feed.test.mjs
//!
//! The Linux update feed the release pipeline writes and verification reads
//! (`scripts/prepare-linux-update-feed.mjs`). Each architecture pins its exact AppImage, DEB and
//! RPM bytes; the AppImage also stays in the legacy top-level fields older builds read.

use std::io::Read;
use std::path::{Path, PathBuf};

use base64::Engine;
use sha2::{Digest, Sha512};

/// A feed could not be prepared or verified.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum FeedError {
    /// The architecture or version is not supported.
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
