//! port-of: main/services/design-canvas/resolve-core.test.ts

use std::os::unix::fs::symlink;
use std::path::PathBuf;

use aiden_design_canvas::canvas_store::{DesignResolveResult, design_url, resolve_design_file};
use pretty_assertions::assert_eq;

struct WorkspaceFixture {
    _dir: tempfile::TempDir,
    base: PathBuf,
    root: PathBuf,
    outside: PathBuf,
}

fn workspace() -> WorkspaceFixture {
    let dir = tempfile::tempdir().unwrap();
    let base = std::fs::canonicalize(dir.path()).unwrap();
    let root = base.join("workspace");
    let outside = base.join("outside");
    std::fs::create_dir_all(root.join("design")).unwrap();
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(root.join("design/a.html"), "<p>a</p>").unwrap();
    std::fs::write(root.join("design/my page.html"), "<p>spaced</p>").unwrap();
    std::fs::write(base.join("secret.txt"), "secret").unwrap();
    std::fs::write(outside.join("x.html"), "<p>outside</p>").unwrap();
    WorkspaceFixture { _dir: dir, base, root, outside }
}

/// ts: a workspace HTML file is served as UTF-8 HTML with its real path and size
#[test]
fn workspace_html_file_served_as_utf8_with_real_path_and_size() {
    let fx = workspace();
    let result = resolve_design_file(&fx.root, "design/a.html");
    assert_eq!(
        result,
        DesignResolveResult::Ok {
            absolute: fx.root.join("design/a.html"),
            mime_type: "text/html; charset=utf-8",
            size: 8,
        },
    );
}

/// ts: percent-encoded segments are decoded before lookup
#[test]
fn percent_encoded_segments_decoded_before_lookup() {
    let fx = workspace();
    let result = resolve_design_file(&fx.root, "design/my%20page.html");
    match result {
        DesignResolveResult::Ok { absolute, .. } => assert_eq!(absolute, fx.root.join("design/my page.html")),
        other => panic!("expected Ok, got {other:?}"),
    }
    assert!(matches!(resolve_design_file(&fx.root, "/design/a.html"), DesignResolveResult::Ok { .. }));
}

/// ts: traversal, encoded or not, never leaves the workspace
#[test]
fn traversal_encoded_or_not_never_leaves_workspace() {
    let fx = workspace();
    for url_path in [
        "%2e%2e/secret.txt",
        "%2E%2E/secret.txt",
        "../secret.txt",
        "design/../../secret.txt",
        "design/%2e%2e/%2e%2e/secret.txt",
        "design%2f..%2f..%2fsecret.txt",
        "design%5c..%5c..%5csecret.txt",
        "design/./a.html",
        "design//a.html",
        "",
        "%",
        "design/a.html%00.txt",
    ] {
        assert_eq!(resolve_design_file(&fx.root, url_path), DesignResolveResult::Err { status: 404 }, "{url_path}");
    }
}

/// ts: a symlinked file pointing outside the workspace is not served
#[test]
fn symlinked_file_pointing_outside_workspace_not_served() {
    let fx = workspace();
    symlink(fx.base.join("secret.txt"), fx.root.join("design/escape.txt")).unwrap();
    symlink(fx.base.join("secret.txt"), fx.root.join("design/escape.html")).unwrap();
    assert_eq!(resolve_design_file(&fx.root, "design/escape.txt"), DesignResolveResult::Err { status: 404 });
    assert_eq!(resolve_design_file(&fx.root, "design/escape.html"), DesignResolveResult::Err { status: 404 });
}

/// ts: a symlinked directory pointing outside the workspace is not served
#[test]
fn symlinked_directory_pointing_outside_workspace_not_served() {
    let fx = workspace();
    symlink(&fx.outside, fx.root.join("design/inner")).unwrap();
    assert_eq!(resolve_design_file(&fx.root, "design/inner/x.html"), DesignResolveResult::Err { status: 404 });
}

/// ts: a symlink that stays inside the workspace is served at its real path
#[test]
fn symlink_inside_workspace_served_at_real_path() {
    let fx = workspace();
    symlink(fx.root.join("design/a.html"), fx.root.join("design/alias.html")).unwrap();
    match resolve_design_file(&fx.root, "design/alias.html") {
        DesignResolveResult::Ok { absolute, .. } => assert_eq!(absolute, fx.root.join("design/a.html")),
        other => panic!("expected Ok, got {other:?}"),
    }
}

/// ts: an in-workspace symlink to a hidden or unsupported file is not served
#[test]
fn in_workspace_symlink_to_hidden_or_unsupported_file_not_served() {
    let fx = workspace();
    std::fs::write(fx.root.join(".env"), "TOKEN=1").unwrap();
    std::fs::write(fx.root.join("key.pem"), "key").unwrap();
    symlink(fx.root.join(".env"), fx.root.join("design/env.txt")).unwrap();
    symlink(fx.root.join("key.pem"), fx.root.join("design/key.txt")).unwrap();
    assert_eq!(resolve_design_file(&fx.root, "design/env.txt"), DesignResolveResult::Err { status: 404 });
    assert_eq!(resolve_design_file(&fx.root, "design/key.txt"), DesignResolveResult::Err { status: 404 });
}

/// ts: missing files, directories and extensionless files are not found
#[test]
fn missing_files_directories_and_extensionless_files_not_found() {
    let fx = workspace();
    std::fs::create_dir(fx.root.join("design/pages")).unwrap();
    std::fs::write(fx.root.join("design/README"), "readme").unwrap();
    for url_path in ["design/missing.html", "design", "design/pages", "design/README"] {
        assert_eq!(resolve_design_file(&fx.root, url_path), DesignResolveResult::Err { status: 404 }, "{url_path}");
    }
}

/// ts: dotfiles, dot-folders and unsupported types are forbidden without reading disk
#[test]
fn dotfiles_dot_folders_and_unsupported_types_forbidden_without_reading_disk() {
    let fx = workspace();
    std::fs::create_dir(fx.root.join(".git")).unwrap();
    std::fs::write(fx.root.join(".git/config"), "[core]").unwrap();
    std::fs::write(fx.root.join("design/.env"), "TOKEN=1").unwrap();
    std::fs::write(fx.root.join("design/a.exe"), "MZ").unwrap();
    for url_path in [".git/config", "design/.env", "design/a.exe", "%2egit/config"] {
        assert_eq!(resolve_design_file(&fx.root, url_path), DesignResolveResult::Err { status: 403 }, "{url_path}");
    }
    assert_eq!(
        resolve_design_file(std::path::Path::new("/nonexistent-aiden-root"), "design/a.exe"),
        DesignResolveResult::Err { status: 403 },
    );
}

/// ts: a file above 8 MiB is refused as too large; 8 MiB exactly is served
#[test]
fn file_above_8_mib_refused_and_exact_8_mib_served() {
    let fx = workspace();
    std::fs::write(fx.root.join("design/big.png"), vec![0u8; 9 * 1024 * 1024]).unwrap();
    std::fs::write(fx.root.join("design/edge.png"), vec![0u8; 8 * 1024 * 1024]).unwrap();
    assert_eq!(resolve_design_file(&fx.root, "design/big.png"), DesignResolveResult::Err { status: 413 });
    match resolve_design_file(&fx.root, "design/edge.png") {
        DesignResolveResult::Ok { mime_type, .. } => assert_eq!(mime_type, "image/png"),
        other => panic!("expected Ok, got {other:?}"),
    }
}

/// ts: a workspace root that no longer exists serves nothing
#[test]
fn nonexistent_workspace_root_serves_nothing() {
    let fx = workspace();
    assert_eq!(resolve_design_file(&fx.root.join("gone"), "design/a.html"), DesignResolveResult::Err { status: 404 });
}

/// ts: designUrl encodes each segment and round-trips through resolveDesignFile
#[test]
fn design_url_encodes_each_segment_and_round_trips() {
    let fx = workspace();
    let grant = "a".repeat(52);
    let url = design_url(&grant, "design/my page.html");
    assert_eq!(url, format!("aiden-design://{grant}/design/my%20page.html"));
    let prefix = format!("aiden-design://{grant}/");
    let raw_path = url.strip_prefix(&prefix).unwrap();
    assert!(matches!(resolve_design_file(&fx.root, raw_path), DesignResolveResult::Ok { .. }));
    assert_eq!(design_url(&grant, "a#b?.html"), format!("aiden-design://{grant}/a%23b%3F.html"));
}
