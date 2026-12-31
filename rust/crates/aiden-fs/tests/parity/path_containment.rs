//! port-of: main/shared/path-containment.test.ts

use std::io::ErrorKind;
use std::path::Path;

use aiden_fs::path_containment::{
    PathContainmentOptions, PathFlavor, assert_path_inside, is_path_inside, is_path_inside_with,
    resolve_real_path_inside,
};

const ROOT: &str = "/srv/aiden/root";

fn inside(candidate: &str) -> bool {
    is_path_inside(Path::new(ROOT), Path::new(candidate))
}

/// ts: isPathInside rejects traversal, sibling prefixes, and foreign absolute paths
#[test]
fn is_path_inside_rejects_traversal_sibling_prefixes_and_foreign_absolute_paths() {
    for hostile in [
        "/srv/aiden/root/..",
        "/srv/aiden/root/../root-evil/file",
        "/srv/aiden/root/a/../../etc/passwd",
        "/srv/aiden/root-evil",
        "/etc/passwd",
    ] {
        assert!(!inside(hostile), "{hostile}");
    }
}

/// ts: isPathInside accepts in-root names that merely begin with two dots
#[test]
fn is_path_inside_accepts_in_root_names_that_merely_begin_with_two_dots() {
    for path in ["/srv/aiden/root/..cache", "/srv/aiden/root/nested/..hidden/x.txt", "/srv/aiden/root/a/../b"] {
        assert!(inside(path), "{path}");
    }
}

/// ts: isPathInside treats the root itself according to allowRoot
#[test]
fn is_path_inside_treats_the_root_itself_according_to_allow_root() {
    assert!(inside("/srv/aiden/root/"));
    let strict = PathContainmentOptions { allow_root: false, ..PathContainmentOptions::default() };
    assert!(!is_path_inside_with(ROOT, ROOT, strict));
    assert!(is_path_inside_with(ROOT, "/srv/aiden/root/child", strict));
}

/// ts: isPathInside handles Windows separators, drives, and UNC roots
#[test]
fn is_path_inside_handles_windows_separators_drives_and_unc_roots() {
    let windows = PathContainmentOptions { flavor: PathFlavor::Windows, ..PathContainmentOptions::default() };
    let inside = |candidate: &str| is_path_inside_with("C:\\Users\\aiden\\work", candidate, windows);
    assert!(inside("C:\\Users\\aiden\\work\\src\\a.ts"));
    assert!(inside("C:\\Users\\aiden\\work\\..cache"));
    assert!(!inside("C:\\Users\\aiden\\work\\..\\secret"));
    assert!(!inside("D:\\Users\\aiden\\work\\src"));
    assert!(!inside("\\\\server\\share\\work"));
}

/// ts: assertPathInside throws the caller's message only for escapes
#[test]
fn assert_path_inside_throws_the_caller_s_message_only_for_escapes() {
    let root = Path::new(ROOT);
    assert_eq!(assert_path_inside(root, &root.join("ok"), "escaped"), Ok(()));
    assert_eq!(assert_path_inside(root, &root.join("../x"), "escaped"), Err("escaped".to_owned()));
}

/// rust-only: a case main had until v0.75.0, "resolveRealPathInside follows symlinks before deciding containment"
#[cfg(unix)]
#[test]
fn resolve_real_path_inside_follows_symlinks_before_deciding_containment() {
    use std::os::unix::fs::symlink;
    let base = tempfile::tempdir().unwrap();
    let root = base.path().join("root");
    let outside = base.path().join("outside");
    std::fs::create_dir_all(root.join("inner")).unwrap();
    std::fs::create_dir(&outside).unwrap();
    std::fs::write(root.join("inner/file.txt"), "inside").unwrap();
    std::fs::write(outside.join("secret.txt"), "outside").unwrap();
    symlink(&outside, root.join("escape")).unwrap();
    symlink(root.join("inner"), root.join("alias")).unwrap();

    let escaped = root.join("escape/secret.txt");
    assert!(is_path_inside(&root, &escaped), "lexical check cannot see the link");
    assert_eq!(resolve_real_path_inside(&root, &escaped).unwrap(), None);

    let aliased = resolve_real_path_inside(&root, &root.join("alias/file.txt")).unwrap();
    assert!(aliased.unwrap().ends_with("inner/file.txt"));

    let missing = resolve_real_path_inside(&root, &root.join("missing")).unwrap_err();
    assert_eq!(missing.kind(), ErrorKind::NotFound);
}
