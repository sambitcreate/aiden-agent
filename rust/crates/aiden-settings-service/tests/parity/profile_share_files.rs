//! port-of: main/services/profile-share-files.test.ts

use std::collections::HashSet;
use std::fs;
use std::os::unix::fs::{PermissionsExt as _, symlink};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use aiden_settings_service::profile_share::{
    PROFILE_SHARE_DIRECTORY_PREFIX, PROFILE_SHARE_FILE_NAME, PROFILE_SHARE_STALE_AGE,
    cleanup_stale_profile_share_directories, create_profile_share_file, write_profile_share_export,
};

fn mode(path: &Path) -> u32 {
    fs::metadata(path).unwrap().permissions().mode() & 0o777
}

/// ts: creates a private, uniquely named temporary PNG
#[test]
fn creates_a_private_uniquely_named_temporary_png() {
    let root = tempfile::tempdir().unwrap();
    let image = b"private aggregate image";
    let created = create_profile_share_file(image, root.path()).unwrap();
    let again = create_profile_share_file(image, root.path()).unwrap();
    assert_ne!(created.directory, again.directory);
    assert_eq!(created.file_path.file_name().unwrap(), PROFILE_SHARE_FILE_NAME);
    assert!(created.directory.file_name().unwrap().to_string_lossy().starts_with(PROFILE_SHARE_DIRECTORY_PREFIX));
    assert_eq!(fs::read(&created.file_path).unwrap(), image);
    assert_eq!(mode(&created.directory), 0o700);
    assert_eq!(mode(&created.file_path), 0o600);
}

/// ts: removes only stale, inactive Aiden share directories
#[test]
fn removes_only_stale_inactive_aiden_share_directories() {
    let root = tempfile::tempdir().unwrap();
    let directory = |name: &str| -> PathBuf {
        let path = root.path().join(name);
        fs::create_dir(&path).unwrap();
        path
    };
    let now = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
    let age = |path: &Path, mtime: SystemTime| {
        fs::File::open(path).unwrap().set_modified(mtime).unwrap();
    };
    let stale = directory("aiden-profile-share-stale");
    let active = directory("aiden-profile-share-active");
    let fresh = directory("aiden-profile-share-fresh");
    let unrelated = directory("unrelated-share");
    let stale_mtime = now - PROFILE_SHARE_STALE_AGE - Duration::from_secs(1);
    for path in [&stale, &active, &unrelated] {
        age(path, stale_mtime);
    }
    age(&fresh, now - Duration::from_secs(1));

    let removed = cleanup_stale_profile_share_directories(root.path(), &HashSet::from([active.clone()]), now);
    assert_eq!(removed.unwrap(), 1);
    assert!(!stale.exists());
    assert!(active.exists() && fresh.exists() && unrelated.exists());
}

/// ts: writes a private Linux export without following symbolic links
#[test]
fn writes_a_private_export_without_following_symbolic_links() {
    let root = tempfile::tempdir().unwrap();
    let target = root.path().join("profile.png");
    fs::write(&target, "older and longer").unwrap();
    fs::set_permissions(&target, fs::Permissions::from_mode(0o644)).unwrap();
    write_profile_share_export(&target, b"image").unwrap();
    assert_eq!(fs::read(&target).unwrap(), b"image");
    assert_eq!(mode(&target), 0o600);

    let protected = root.path().join("protected.png");
    let link = root.path().join("link.png");
    fs::write(&protected, "keep").unwrap();
    symlink(&protected, &link).unwrap();
    assert!(write_profile_share_export(&link, b"replace").is_err());
    assert_eq!(fs::read_to_string(&protected).unwrap(), "keep");
}
