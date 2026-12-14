//! port-of: main/services/workspace-artifacts/file-policy.linux.test.ts
//! Note: Rust uses `rustix::fs::openat` descriptor traversal on both macOS and Linux, so all 4
//! cases execute directly on macOS and Linux alike.

use std::os::unix::fs::MetadataExt;
use std::path::PathBuf;

use aiden_agent_core::CancelSignal;
use aiden_artifacts::file_policy::{
    ArtifactFileError, ConfinedFileIdentity, ConfinedReadHooks, FileIdentity, capture_root_identity,
    read_confined_artifact_file, read_workspace_artifact_file,
};
use tempfile::TempDir;

fn fixture() -> (TempDir, PathBuf, PathBuf, ConfinedFileIdentity) {
    let dir = TempDir::new().expect("tempdir");
    let base = std::fs::canonicalize(dir.path()).expect("canonicalize");
    let root = base.join("workspace");
    std::fs::create_dir_all(root.join("selected/nested")).expect("mkdir");
    std::fs::write(root.join("selected/nested/data.txt"), "ordinary workspace data\n").expect("write data");
    std::fs::write(root.join(".env"), "PRIVATE_FIXTURE_VALUE").expect("write env");
    let meta = std::fs::metadata(root.join("selected/nested/data.txt")).expect("stat");
    let root_id = capture_root_identity(&root).expect("root identity");
    let identity = ConfinedFileIdentity { root: root_id, file: FileIdentity { device: meta.dev(), inode: meta.ino() } };
    (dir, base, root, identity)
}

/// ts: Linux artifact reads ordinary and empty files without the macOS native helper
#[test]
fn linux_artifact_reads_ordinary_and_empty_files_without_the_macos_native_helper() {
    let (_dir, _base, root, _) = fixture();
    assert_eq!(
        read_workspace_artifact_file(&root, "selected/nested/data.txt", None, None).expect("read"),
        "ordinary workspace data\n"
    );
    std::os::unix::fs::symlink("selected/nested/data.txt", root.join("safe-alias.txt")).expect("symlink");
    assert_eq!(
        read_workspace_artifact_file(&root, "safe-alias.txt", None, None).expect("read symlink"),
        "ordinary workspace data\n"
    );
    std::fs::write(root.join("empty.txt"), "").expect("empty");
    assert_eq!(read_workspace_artifact_file(&root, "empty.txt", None, None).expect("read empty"), "");
    std::fs::write(root.join(".env.example"), "TEMPLATE=").expect("env example");
    assert_eq!(read_workspace_artifact_file(&root, ".env.example", None, None).expect("read env.example"), "TEMPLATE=");
}

/// ts: Linux artifact reads deny lexical/canonical secret aliases and report pre-open directory or file replacement as a change
#[test]
fn linux_artifact_reads_deny_lexical_canonical_secret_aliases_and_report_pre_open_directory_or_file_replacement_as_a_change()
 {
    let (_dir, _base, root, _) = fixture();
    std::os::unix::fs::symlink(".env", root.join("ordinary.txt")).expect("symlink env");
    let err1 = read_workspace_artifact_file(&root, ".env", None, None).unwrap_err();
    assert!(err1.to_string().contains("Credential files"));
    let err2 = read_workspace_artifact_file(&root, "ordinary.txt", None, None).unwrap_err();
    assert!(err2.to_string().contains("Credential files"));

    let root_clone = root.clone();
    let err3 = read_workspace_artifact_file(
        &root,
        "selected/nested/data.txt",
        None,
        Some(&move || {
            std::fs::rename(root_clone.join("selected"), root_clone.join("held")).expect("rename");
            std::os::unix::fs::symlink("held", root_clone.join("selected")).expect("symlink");
        }),
    )
    .unwrap_err();
    assert!(matches!(err3, ArtifactFileError::Changed(_)));

    std::fs::remove_file(root.join("selected")).expect("unlink");
    std::fs::rename(root.join("held"), root.join("selected")).expect("restore");

    let root_clone2 = root.clone();
    let err4 = read_workspace_artifact_file(
        &root,
        "selected/nested/data.txt",
        None,
        Some(&move || {
            std::fs::rename(root_clone2.join("selected/nested/data.txt"), root_clone2.join("original.txt"))
                .expect("mv");
            std::fs::write(root_clone2.join("selected/nested/data.txt"), "REPLACEMENT_FIXTURE_VALUE").expect("write");
        }),
    )
    .unwrap_err();
    assert!(matches!(err4, ArtifactFileError::Changed(_)));
}

/// ts: Linux descriptor traversal retains the opened directory during an adversarial mid-walk swap
#[test]
fn linux_descriptor_traversal_retains_the_opened_directory_during_an_adversarial_mid_walk_swap() {
    let (_dir, base, root, identity) = fixture();
    let outside = base.join("outside");
    std::fs::create_dir_all(outside.join("nested")).expect("mkdir outside");
    std::fs::write(outside.join("nested/data.txt"), "OUTSIDE_PRIVATE_VALUE").expect("write outside");

    let swap = |rel: &str| {
        if rel != "selected" {
            return;
        }
        std::fs::rename(root.join("selected"), root.join("displaced")).expect("rename");
        std::os::unix::fs::symlink(&outside, root.join("selected")).expect("symlink outside");
    };
    let content = read_confined_artifact_file(
        &identity,
        "selected/nested/data.txt",
        None,
        ConfinedReadHooks { after_directory_open: Some(&swap), after_read: None },
    )
    .expect("read");
    assert_eq!(String::from_utf8(content).expect("utf8"), "ordinary workspace data\n");
}

/// ts: Linux descriptor reads reject changed root identity, late hard links, oversized data and cancellation
#[test]
fn linux_descriptor_reads_reject_changed_root_identity_late_hard_links_oversized_data_and_cancellation() {
    let (_dir, _base, root, identity) = fixture();

    let mut wrong_root = identity.clone();
    wrong_root.root.inode = 0;
    assert!(matches!(
        read_confined_artifact_file(&wrong_root, "selected/nested/data.txt", None, ConfinedReadHooks::default()),
        Err(ArtifactFileError::ConfinedChanged)
    ));

    let link_hook = || {
        std::fs::hard_link(root.join("selected/nested/data.txt"), root.join("extra-link")).expect("hard_link");
    };
    assert!(matches!(
        read_confined_artifact_file(
            &identity,
            "selected/nested/data.txt",
            None,
            ConfinedReadHooks { after_directory_open: None, after_read: Some(&link_hook) }
        ),
        Err(ArtifactFileError::ConfinedChanged)
    ));
    std::fs::remove_file(root.join("extra-link")).expect("unlink");

    std::fs::write(root.join("selected/nested/data.txt"), vec![b'A'; 1_500_001]).expect("write big");
    let big_meta = std::fs::metadata(root.join("selected/nested/data.txt")).expect("stat big");
    let big_id = ConfinedFileIdentity {
        root: identity.root.clone(),
        file: FileIdentity { device: big_meta.dev(), inode: big_meta.ino() },
    };
    let big_err = read_confined_artifact_file(&big_id, "selected/nested/data.txt", None, ConfinedReadHooks::default())
        .unwrap_err();
    assert!(big_err.to_string().contains("too large"));

    let cancel = CancelSignal::new();
    cancel.cancel();
    assert!(matches!(
        read_confined_artifact_file(&identity, "selected/nested/data.txt", Some(&cancel), ConfinedReadHooks::default()),
        Err(ArtifactFileError::Aborted)
    ));
}
