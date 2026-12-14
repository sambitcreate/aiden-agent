//! port-of: main/services/peer-project-file-io.test.ts

use std::os::unix::fs::{FileTypeExt as _, MetadataExt as _, PermissionsExt as _};
use std::process::Command;

use aiden_peer::{
    PeerProjectFileIdentity, capture_peer_project_root, create_peer_project_file, read_peer_project_file,
};
use pretty_assertions::assert_eq;
use tokio_util::sync::CancellationToken;

/// ts: environment transfer pins the root and leaf identities, refuses overwrites, and creates private files
#[test]
fn environment_transfer_pins_the_root_and_leaf_identities_refuses_overwrites_and_creates_private_files() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = std::fs::canonicalize(tmp.path()).unwrap();
    let root_path = dir.join("project");
    let outside = dir.join("outside");
    std::fs::create_dir(&root_path).unwrap();
    std::fs::create_dir(&outside).unwrap();

    let root = capture_peer_project_root(&root_path).unwrap();
    let cancel = CancellationToken::new();
    create_peer_project_file(&root, ".env", "A=private", &cancel).unwrap();
    let meta = std::fs::metadata(root_path.join(".env")).unwrap();
    assert_eq!(meta.permissions().mode() & 0o777, 0o600);

    let file = PeerProjectFileIdentity { device: meta.dev(), inode: meta.ino() };
    assert_eq!(String::from_utf8(read_peer_project_file(&root, ".env", file).unwrap()).unwrap(), "A=private");
    assert!(create_peer_project_file(&root, ".env", "overwritten", &cancel).is_err());

    std::fs::rename(root_path.join(".env"), root_path.join(".env.original")).unwrap();
    std::fs::write(outside.join("kept"), "outside").unwrap();
    std::os::unix::fs::symlink(outside.join("kept"), root_path.join(".env")).unwrap();
    assert!(read_peer_project_file(&root, ".env", file).is_err());

    let moved = dir.join("project-moved");
    std::fs::rename(&root_path, &moved).unwrap();
    std::os::unix::fs::symlink(&outside, &root_path).unwrap();
    assert!(create_peer_project_file(&root, ".env.new", "private", &cancel).is_err());

    let entries: Vec<String> =
        std::fs::read_dir(&outside).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
    assert_eq!(entries, vec!["kept".to_owned()]);
}

/// ts: Linux environment reads reject a FIFO substituted after admission without waiting for a writer
#[test]
fn linux_environment_reads_reject_a_fifo_substituted_after_admission_without_waiting_for_a_writer() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = std::fs::canonicalize(tmp.path()).unwrap();
    let root = capture_peer_project_root(&dir).unwrap();
    let filename = dir.join(".env");
    std::fs::write(&filename, "APPROVED=1").unwrap();
    let admitted = std::fs::symlink_metadata(&filename).unwrap();
    std::fs::rename(&filename, dir.join(".env.original")).unwrap();

    let status = Command::new("mkfifo").arg(&filename).status().expect("mkfifo available");
    assert!(status.success());

    let file = PeerProjectFileIdentity { device: admitted.dev(), inode: admitted.ino() };
    let err = read_peer_project_file(&root, ".env", file).unwrap_err();
    assert!(err.contains("environment file changed") || err.contains("changed"), "unexpected error: {err}");
    assert!(std::fs::symlink_metadata(&filename).unwrap().file_type().is_fifo());
    assert_eq!(std::fs::read_to_string(dir.join(".env.original")).unwrap(), "APPROVED=1");
}
