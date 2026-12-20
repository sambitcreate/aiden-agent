//! port-of: main/services/app-updater-linux.test.ts
//!
//! Linux AppImage update eligibility and atomic replacement (`app-updater-linux.ts`). Only a
//! mounted, replaceable type-2 AppImage owns its updates; distro packages stay external. The old
//! image stays intact until the fully copied, digest-verified image is durable.

use std::io::{Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use base64::Engine;
use sha2::{Digest, Sha512};

/// Type-2 AppImage ELF marker bytes 8..11.
const APPIMAGE_MAGIC: &[u8; 3] = b"AI\x02";

/// The runtime facts that decide whether the current AppImage can update itself.
#[derive(Debug, Clone, Default)]
pub struct LinuxAppImageUpdateRuntime {
    /// The `$APPIMAGE` path.
    pub app_image: Option<PathBuf>,
    /// The `$APPDIR` mount.
    pub app_dir: Option<PathBuf>,
    /// `process.resourcesPath`.
    pub resources_path: PathBuf,
    /// `process.execPath`.
    pub executable_path: PathBuf,
    /// `/proc/self/mountinfo` contents (read when absent).
    pub mount_info: Option<String>,
    /// The expected owner, when known.
    pub uid: Option<u32>,
}

/// Why an AppImage replacement was refused.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AppImageUpdateError {
    /// This installation cannot update itself.
    #[error("AppImage update installation is unavailable.")]
    Unavailable,
    /// The downloaded file is not a regular type-2 AppImage.
    #[error("The downloaded AppImage is unavailable.")]
    InstallerUnavailable,
    /// The downloaded file was truncated.
    #[error("The downloaded AppImage was truncated.")]
    Truncated,
    /// The copy failed.
    #[error("The downloaded AppImage could not be copied.")]
    CopyFailed,
    /// The downloaded file's digest changed after it was fetched.
    #[error("The downloaded AppImage checksum changed.")]
    ChecksumChanged,
    /// The current image changed while the replacement was being prepared.
    #[error("The current AppImage changed during installation.")]
    Changed,
    /// The current path is no longer a regular file.
    #[error("The current AppImage is no longer a regular file.")]
    NotRegular,
    /// A filesystem operation failed.
    #[error("{0}")]
    Io(String),
}

impl From<std::io::Error> for AppImageUpdateError {
    fn from(error: std::io::Error) -> Self {
        Self::Io(error.to_string())
    }
}

fn mode(path: &Path) -> Option<u32> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path).ok().map(|metadata| metadata.permissions().mode())
}

fn access(path: &Path, bits: u32) -> bool {
    // `accessSync(2)` asks what this user may do: any granted class is enough, so compare the
    // owner/group/other read (or write, or execute) bit positions, not all three at once.
    mode(path).is_some_and(|mode| {
        let readable = bits & 0o444 == 0 || mode & 0o444 != 0;
        let writable = bits & 0o222 == 0 || mode & 0o222 != 0;
        let executable = bits & 0o111 == 0 || mode & 0o111 != 0;
        readable && writable && executable
    })
}

/// Lexical containment: `candidate` is `root` or a descendant (`path.relative` semantics).
fn is_path_inside(root: &Path, candidate: &Path) -> bool {
    if candidate == root {
        return true;
    }
    let mut root_components = root.components();
    for component in candidate.components() {
        match root_components.next() {
            Some(a) if a == component => {}
            // The candidate continues below the root once every root component matched.
            None => return true,
            _ => return false,
        }
    }
    root_components.next().is_none()
}

/// `isRegularAppImage`: absolute, single-link, owned as expected, and a type-2 AppImage header.
pub fn is_regular_app_image(file: &Path, uid: Option<u32>) -> bool {
    let Some(text) = file.to_str() else { return false };
    if !file.is_absolute() || text.contains('\0') {
        return false;
    }
    use std::os::unix::fs::MetadataExt;
    let Ok(metadata) = std::fs::symlink_metadata(file) else { return false };
    if !metadata.file_type().is_file()
        || metadata.nlink() != 1
        || uid.is_some_and(|expected| metadata.uid() != expected)
    {
        return false;
    }
    let Ok(mut file) = std::fs::File::open(file) else { return false };
    let Ok(opened) = file.metadata() else { return false };
    if !opened.file_type().is_file()
        || opened.dev() != metadata.dev()
        || opened.ino() != metadata.ino()
        || opened.nlink() != 1
    {
        return false;
    }
    let mut header = [0u8; 11];
    if file.read_exact(&mut header).is_err() {
        return false;
    }
    header[..4] == [0x7f, b'E', b'L', b'F'] && &header[8..11] == APPIMAGE_MAGIC
}

fn decode_mount_field(field: &str) -> String {
    let bytes = field.as_bytes();
    let mut out = String::new();
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'\\' && index + 3 < bytes.len() {
            let octal = &bytes[index + 1..index + 4];
            if octal.iter().all(|b| (b'0'..=b'7').contains(b))
                && let Ok(text) = std::str::from_utf8(octal)
                && let Ok(value) = u8::from_str_radix(text, 8)
            {
                out.push(value as char);
                index += 4;
                continue;
            }
        }
        out.push(bytes[index] as char);
        index += 1;
    }
    out
}

fn mounted_from_app_dir(app_dir: &Path, mount_info: &str) -> bool {
    mount_info.lines().any(|line| {
        let Some((fields, filesystem)) = line.split_once(" - ") else { return false };
        let mount = fields.split(' ').nth(4).map(decode_mount_field);
        let kind = filesystem.split(' ').next().unwrap_or("");
        mount.as_deref() == app_dir.to_str() && (kind == "fuse" || kind.starts_with("fuse.") || kind == "squashfs")
    })
}

/// `canUpdateLinuxAppImage`.
pub fn can_update_linux_app_image(runtime: &LinuxAppImageUpdateRuntime) -> bool {
    let (Some(image), Some(app_dir)) = (runtime.app_image.as_deref(), runtime.app_dir.as_deref()) else {
        return false;
    };
    if !app_dir.is_absolute() || !is_regular_app_image(image, runtime.uid) {
        return false;
    }
    let Ok(real_image) = std::fs::canonicalize(image) else { return false };
    let Ok(real_app_dir) = std::fs::canonicalize(app_dir) else { return false };
    if real_image != image || real_app_dir != app_dir || !app_dir.is_dir() {
        return false;
    }
    let Ok(resources) = std::fs::canonicalize(&runtime.resources_path) else { return false };
    let Ok(executable) = std::fs::canonicalize(&runtime.executable_path) else { return false };
    if !is_path_inside(app_dir, &resources) || !is_path_inside(app_dir, &executable) {
        return false;
    }
    let config = resources.join("app-update.yml");
    let Ok(config_metadata) = std::fs::symlink_metadata(&config) else { return false };
    if !config_metadata.file_type().is_file() || config_metadata.len() == 0 || config_metadata.len() > 65_536 {
        return false;
    }
    if !access(&config, 0o444) {
        return false;
    }
    match std::fs::read_to_string(resources.join("package-type")) {
        Ok(kind) => {
            if kind.trim() != "appimage" {
                return false;
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(_) => return false,
    }
    if mode(image).is_none_or(|mode| mode & 0o300 != 0o300) {
        return false;
    }
    if !access(image, 0o444 | 0o222 | 0o111) {
        return false;
    }
    let Some(parent) = image.parent() else { return false };
    if !access(parent, 0o222 | 0o111) {
        return false;
    }
    let mounts = match &runtime.mount_info {
        Some(mounts) => mounts.clone(),
        None => match std::fs::read_to_string("/proc/self/mountinfo") {
            Ok(mounts) => mounts,
            Err(_) => return false,
        },
    };
    mounted_from_app_dir(app_dir, &mounts)
}

/// The identity a replacement must not silently overwrite.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppImageIdentity {
    /// The image path.
    pub path: PathBuf,
    /// The filesystem device.
    pub dev: u64,
    /// The inode.
    pub ino: u64,
}

/// `appImageIdentity`.
pub fn app_image_identity(file: &Path) -> Result<AppImageIdentity, AppImageUpdateError> {
    use std::os::unix::fs::MetadataExt;
    let metadata = std::fs::symlink_metadata(file)?;
    if !metadata.file_type().is_file() {
        return Err(AppImageUpdateError::NotRegular);
    }
    Ok(AppImageIdentity { path: file.to_path_buf(), dev: metadata.dev(), ino: metadata.ino() })
}

fn still_current(current: &AppImageIdentity) -> bool {
    use std::os::unix::fs::MetadataExt;
    std::fs::symlink_metadata(&current.path)
        .is_ok_and(|metadata| metadata.dev() == current.dev && metadata.ino() == current.ino)
}

fn valid_sha512(value: &str) -> bool {
    value.len() == 88
        && value.ends_with("==")
        && value[..86].bytes().all(|b| b.is_ascii_alphanumeric() || b == b'+' || b == b'/')
}

/// `replaceAppImageAtomically`: copy, verify, fsync, then rename over the current filename.
pub fn replace_app_image_atomically(
    current: &AppImageIdentity,
    installer: &Path,
    sha512: &str,
    eligible: &dyn Fn() -> bool,
) -> Result<PathBuf, AppImageUpdateError> {
    if !eligible() || !still_current(current) || !is_regular_app_image(installer, None) || !valid_sha512(sha512) {
        return Err(AppImageUpdateError::Unavailable);
    }
    let Some(parent) = current.path.parent() else { return Err(AppImageUpdateError::Unavailable) };
    let temporary = parent.join(format!(".aiden-update-{}.tmp", random_hex()));
    let result = install_copy(current, installer, sha512, eligible, &temporary);
    if result.is_err() {
        let _ignored = std::fs::remove_file(&temporary);
    }
    result
}

fn random_hex() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    format!("{:x}{:x}", std::process::id(), NEXT.fetch_add(1, Ordering::SeqCst))
}

fn install_copy(
    current: &AppImageIdentity,
    installer: &Path,
    sha512: &str,
    eligible: &dyn Fn() -> bool,
    temporary: &Path,
) -> Result<PathBuf, AppImageUpdateError> {
    use std::os::unix::fs::PermissionsExt;
    let mut source = std::fs::OpenOptions::new().read(true).open(installer)?;
    let source_info = source.metadata()?;
    if !source_info.is_file() {
        return Err(AppImageUpdateError::InstallerUnavailable);
    }
    let mut target = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(temporary)?;
    let mut hash = Sha512::new();
    let mut buffer = vec![0u8; 1024 * 1024];
    let mut copied = 0u64;
    while copied < source_info.len() {
        let want = (source_info.len() - copied).min(buffer.len() as u64) as usize;
        let read = source.read(&mut buffer[..want])?;
        if read == 0 {
            return Err(AppImageUpdateError::Truncated);
        }
        hash.update(&buffer[..read]);
        target.write_all(&buffer[..read]).map_err(|_| AppImageUpdateError::CopyFailed)?;
        copied += read as u64;
    }
    if source.metadata()?.len() != source_info.len() {
        return Err(AppImageUpdateError::ChecksumChanged);
    }
    if base64::engine::general_purpose::STANDARD.encode(hash.finalize()) != sha512 {
        return Err(AppImageUpdateError::ChecksumChanged);
    }
    target.set_permissions(std::fs::Permissions::from_mode(0o755))?;
    target.sync_all()?;
    drop(target);
    if !eligible() || !still_current(current) {
        return Err(AppImageUpdateError::Changed);
    }
    std::fs::rename(temporary, &current.path)?;
    if let Ok(directory) = std::fs::File::open(current.path.parent().unwrap_or(Path::new("/"))) {
        let _ignored = directory.sync_all();
    }
    Ok(current.path.clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn containment_is_lexical() {
        assert!(is_path_inside(Path::new("/a/b"), Path::new("/a/b/c")));
        assert!(is_path_inside(Path::new("/a/b"), Path::new("/a/b")));
        assert!(!is_path_inside(Path::new("/a/b"), Path::new("/a/b-evil")));
        assert!(!is_path_inside(Path::new("/a/b"), Path::new("/a")));
    }

    #[test]
    fn sha512_shape() {
        assert!(valid_sha512(&format!("{}==", "A".repeat(86))));
        assert!(!valid_sha512("short"));
        assert!(!valid_sha512(&format!("{}=", "A".repeat(87))));
    }
}
