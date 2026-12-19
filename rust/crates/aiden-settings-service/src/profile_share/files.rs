//! `main/services/profile-share-files.ts`: the private temporary image a share offers, the file a
//! person saves, and the leftovers of earlier runs.

use std::collections::HashSet;
use std::fs::{self, DirBuilder, File, OpenOptions, Permissions};
use std::io::{self, ErrorKind, Write as _};
use std::os::unix::fs::{DirBuilderExt as _, OpenOptionsExt as _, PermissionsExt as _};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use aiden_core::{IdSource as _, RandomIds};

pub const PROFILE_SHARE_DIRECTORY_PREFIX: &str = "aiden-profile-share-";
pub const PROFILE_SHARE_FILE_NAME: &str = "Aiden-usage-profile.png";
pub const PROFILE_SHARE_STALE_AGE: Duration = Duration::from_secs(24 * 60 * 60);

/// `ProfileShareFile`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProfileShareFile {
    pub directory: PathBuf,
    pub file_path: PathBuf,
}

/// `createProfileShareFile`: the image alone in a directory only this person can open.
///
/// # Errors
/// The file error; the directory is gone then.
pub fn create_profile_share_file(image: &[u8], temporary_root: &Path) -> io::Result<ProfileShareFile> {
    let directory = temporary_root.join(format!("{PROFILE_SHARE_DIRECTORY_PREFIX}{}", RandomIds.uuid()));
    DirBuilder::new().mode(0o700).create(&directory)?;
    let file_path = directory.join(PROFILE_SHARE_FILE_NAME);
    let written = fs::set_permissions(&directory, Permissions::from_mode(0o700))
        .and_then(|()| OpenOptions::new().write(true).create_new(true).mode(0o600).open(&file_path))
        .and_then(|mut file| file.write_all(image));
    match written {
        Ok(()) => Ok(ProfileShareFile { directory, file_path }),
        Err(error) => {
            remove_profile_share_directory(&directory).ok();
            Err(error)
        }
    }
}

/// `removeProfileShareDirectory`; one that is already gone is fine.
///
/// # Errors
/// The file error.
pub fn remove_profile_share_directory(directory: &Path) -> io::Result<()> {
    match fs::remove_dir_all(directory) {
        Err(error) if error.kind() != ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

/// `writeProfileShareExport`: writes where the person chose, never through a symbolic link, and
/// private even over a file that was not.
///
/// # Errors
/// The file error.
pub fn write_profile_share_export(file_path: &Path, image: &[u8]) -> io::Result<()> {
    let mut file: File = aiden_fs::create_no_follow(file_path, 0o600)?;
    // The mode of an existing file stays as it was, so set it before the image goes in.
    file.set_permissions(Permissions::from_mode(0o600))?;
    file.write_all(image)
}

/// `cleanupStaleProfileShareDirectories`: how many leftovers of earlier runs were removed.
///
/// # Errors
/// The file error.
pub fn cleanup_stale_profile_share_directories(
    temporary_root: &Path,
    active: &HashSet<PathBuf>,
    now: SystemTime,
) -> io::Result<usize> {
    let mut removed = 0;
    for entry in fs::read_dir(temporary_root)? {
        let entry = entry?;
        let directory = entry.path();
        let ours = entry.file_name().to_string_lossy().starts_with(PROFILE_SHARE_DIRECTORY_PREFIX);
        if !ours || active.contains(&directory) {
            continue;
        }
        // `DirEntry` does not follow links, so a link named like ours is left alone.
        let modified = match entry.metadata() {
            Ok(info) if info.is_dir() => info.modified()?,
            Ok(_) => continue,
            Err(error) if error.kind() == ErrorKind::NotFound => continue,
            Err(error) => return Err(error),
        };
        if now.duration_since(modified).is_ok_and(|age| age >= PROFILE_SHARE_STALE_AGE) {
            remove_profile_share_directory(&directory)?;
            removed += 1;
        }
    }
    Ok(removed)
}
