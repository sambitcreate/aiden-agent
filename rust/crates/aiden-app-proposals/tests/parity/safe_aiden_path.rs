//! `main/services/app-proposals/safe-aiden-path.test.ts`.
//!
//! port-of: main/services/app-proposals/safe-aiden-path.test.ts

use std::fs;
use std::os::unix::fs::symlink;

use aiden_app_proposals::resolve_safe_aiden_file_path;
use pretty_assertions::assert_eq;

/// ts: resolveSafeAidenFilePath enforces segment validation, symlink confinement, and regular-file leaf checks
#[test]
fn enforces_segment_validation_symlink_confinement_and_regular_file_leaf_checks() {
    let root = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let base = root.path().join(".aiden");
    let resolve = |segments: &[&str]| resolve_safe_aiden_file_path(&base, segments);

    // A valid nested path creates its folders inside the canonical base.
    let valid = resolve(&["agents", "reviewer.md"]).unwrap();
    let real_base = fs::canonicalize(&base).unwrap();
    assert_eq!(valid, real_base.join("agents").join("reviewer.md"));

    assert!(resolve(&[]).unwrap_err().contains("at least one segment"));
    for bad in ["..", ".", "a/b", "a\\b", "bad\0name", ""] {
        assert!(resolve(&[bad]).unwrap_err().contains("Invalid path segment"), "{bad:?}");
    }

    symlink(outside.path(), real_base.join("escaped-dir")).unwrap();
    assert!(resolve(&["escaped-dir", "evil.md"]).unwrap_err().contains("symbolic link"));

    let target = outside.path().join("target.txt");
    fs::write(&target, "secret").unwrap();
    symlink(&target, real_base.join("agents/link.md")).unwrap();
    assert!(resolve(&["agents", "link.md"]).unwrap_err().contains("symbolic link"));

    fs::create_dir(real_base.join("agents/dir-leaf")).unwrap();
    assert!(resolve(&["agents", "dir-leaf"]).unwrap_err().contains("non-regular file"));
}
