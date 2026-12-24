//! Files only this user may read: the helper's directory, registration, socket and handoff.

use std::fs;
use std::io::{self, ErrorKind};
use std::os::unix::fs::{DirBuilderExt as _, FileTypeExt as _, MetadataExt as _, PermissionsExt as _};
use std::path::{Path, PathBuf};

use aiden_fs::{WriteAtomic, write_file_atomic};

/// The longest socket path both macOS (104 bytes with the terminator) and Linux (108) take.
const MAX_SOCKET_PATH_BYTES: usize = 100;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Directory,
    File,
    Socket,
}

fn user_id() -> u32 {
    rustix::process::getuid().as_raw()
}

fn refused(path: &Path, why: &str) -> io::Error {
    io::Error::new(ErrorKind::PermissionDenied, format!("{} {why}", path.display()))
}

/// `assertPrivatePath`: `path` itself (not a link to it) is a `kind`, belongs to this user, and
/// nobody else can open it. [`ErrorKind::PermissionDenied`] means it exists and is not safe.
pub fn assert_private(path: &Path, kind: Kind) -> io::Result<()> {
    let metadata = fs::symlink_metadata(path)?;
    let file_type = metadata.file_type();
    let matches = match kind {
        Kind::Directory => file_type.is_dir(),
        Kind::File => file_type.is_file(),
        Kind::Socket => file_type.is_socket(),
    };
    if !matches {
        return Err(refused(path, "is not what the terminal helper puts there"));
    }
    if metadata.uid() != user_id() {
        return Err(refused(path, "belongs to another user"));
    }
    if metadata.permissions().mode() & 0o077 != 0 {
        return Err(refused(path, "can be opened by other users"));
    }
    Ok(())
}

/// Creates `path` for this user only, or checks that it already is.
pub fn ensure_private_directory(path: &Path) -> io::Result<()> {
    match fs::DirBuilder::new().recursive(true).mode(0o700).create(path) {
        Ok(()) => {}
        Err(error) if error.kind() == ErrorKind::AlreadyExists => {}
        Err(error) => return Err(error),
    }
    let metadata = fs::symlink_metadata(path)?;
    // An older or restored profile may be too open. Only a directory of ours is tightened.
    if metadata.is_dir() && metadata.uid() == user_id() && metadata.permissions().mode() & 0o077 != 0 {
        fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    }
    assert_private(path, Kind::Directory)
}

pub fn write_private(path: &Path, data: &[u8]) -> io::Result<()> {
    write_file_atomic(path, data, WriteAtomic { mode: Some(0o600), ..WriteAtomic::default() }).map_err(io::Error::other)
}

/// `isContainedPrivateDir`: `candidate` is a real directory directly inside `root`.
pub fn is_contained_directory(root: &Path, candidate: &Path) -> bool {
    let named = candidate.file_name().is_some() && candidate.parent() == Some(root);
    let real = || {
        let metadata = fs::symlink_metadata(candidate).ok()?;
        let (root, candidate) = (fs::canonicalize(root).ok()?, fs::canonicalize(candidate).ok()?);
        Some(metadata.is_dir() && candidate.parent() == Some(root.as_path()))
    };
    named && real().unwrap_or(false)
}

/// Where the helper listens: beside its registration, or in a short private directory when a
/// long home folder would make that path longer than a socket's may be.
pub fn socket_path(directory: &Path, name: &str) -> io::Result<PathBuf> {
    let beside = directory.join("pty.sock");
    if beside.as_os_str().len() <= MAX_SOCKET_PATH_BYTES {
        return Ok(beside);
    }
    let short = PathBuf::from(format!("/tmp/aiden-pty-{}", user_id()));
    ensure_private_directory(&short)?;
    let name: String = name.chars().filter(char::is_ascii_alphanumeric).take(32).collect();
    Ok(short.join(format!("{name}.sock")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_private_paths_of_the_right_kind_are_accepted() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("pty");
        ensure_private_directory(&dir).unwrap();
        assert_private(&dir, Kind::Directory).unwrap();

        let file = dir.join("service.json");
        write_private(&file, b"{}").unwrap();
        assert_private(&file, Kind::File).unwrap();
        assert!(assert_private(&file, Kind::Socket).is_err());

        fs::set_permissions(&file, fs::Permissions::from_mode(0o640)).unwrap();
        assert_eq!(assert_private(&file, Kind::File).unwrap_err().kind(), ErrorKind::PermissionDenied);

        let link = dir.join("link.json");
        std::os::unix::fs::symlink(&file, &link).unwrap();
        assert_eq!(assert_private(&link, Kind::File).unwrap_err().kind(), ErrorKind::PermissionDenied);
        assert_eq!(assert_private(&dir.join("none"), Kind::File).unwrap_err().kind(), ErrorKind::NotFound);
    }

    #[test]
    fn a_directory_outside_the_root_is_not_contained() {
        let temp = tempfile::tempdir().unwrap();
        let (root, outside) = (temp.path().join("pty"), temp.path().join("other"));
        ensure_private_directory(&root.join("one")).unwrap();
        ensure_private_directory(&outside).unwrap();
        std::os::unix::fs::symlink(&outside, root.join("link")).unwrap();
        assert!(is_contained_directory(&root, &root.join("one")));
        assert!(!is_contained_directory(&root, &root));
        assert!(!is_contained_directory(&root, &outside));
        assert!(!is_contained_directory(&root, &root.join("link")));
        assert!(!is_contained_directory(&root, &root.join("../other")));
        assert!(!is_contained_directory(&root, &root.join("missing")));
    }

    #[test]
    fn a_long_home_folder_gets_a_short_socket_path() {
        let short = Path::new("/home/u/.config/Aiden/pty-helper/0b6a");
        assert_eq!(socket_path(short, "0b6a").unwrap(), short.join("pty.sock"));
        let long = PathBuf::from(format!("/home/{}/pty-helper", "u".repeat(120)));
        let path = socket_path(&long, "0b6a-11").unwrap();
        assert!(path.as_os_str().len() <= MAX_SOCKET_PATH_BYTES);
        assert!(path.ends_with("0b6a11.sock"));
    }
}
