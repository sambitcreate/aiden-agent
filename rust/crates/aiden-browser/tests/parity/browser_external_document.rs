//! port-of: main/services/browser/external-document.test.ts

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use aiden_browser::external_document::resolve_external_workspace_document;

struct Fixture {
    _dir: tempfile::TempDir,
    base: PathBuf,
    workspace: PathBuf,
    linked_workspace: PathBuf,
}

/// The TS module-level fixture (`aiden-external-doc-` temp dir under its realpath).
fn fixture() -> &'static Fixture {
    static FIXTURE: OnceLock<Fixture> = OnceLock::new();
    FIXTURE.get_or_init(|| {
        let dir = tempfile::Builder::new().prefix("aiden-external-doc-").tempdir().unwrap();
        let base = std::fs::canonicalize(dir.path()).unwrap();
        let workspace = base.join("prompt-lab");
        std::fs::create_dir_all(workspace.join("thermostat")).unwrap();
        std::fs::write(workspace.join("thermostat").join("index.html"), "<h1>hi</h1>").unwrap();
        std::fs::write(workspace.join("thermostat").join("style.css"), "h1{}").unwrap();
        std::fs::write(base.join("outside.html"), "<h1>outside</h1>").unwrap();
        std::os::unix::fs::symlink(base.join("outside.html"), workspace.join("escape.html")).unwrap();
        std::fs::create_dir(workspace.join("folder.html")).unwrap();
        let linked_workspace = base.join("linked-lab");
        std::os::unix::fs::symlink(&workspace, &linked_workspace).unwrap();
        Fixture { _dir: dir, base, workspace, linked_workspace }
    })
}

fn resolve(folder: &Path, supplied: &str) -> Result<PathBuf, String> {
    resolve_external_workspace_document(folder, supplied)
}

fn rejects(folder: &Path, supplied: &str, pattern: &str) {
    let error = resolve(folder, supplied).expect_err(supplied);
    assert!(error.contains(pattern), "{supplied}: {error:?} does not match /{pattern}/");
}

/// ts: workspace HTML resolves from relative and absolute links, including through a symlinked folder
#[test]
fn workspace_html_resolves_from_relative_and_absolute_links_including_through_a_symlinked_folder() {
    let f = fixture();
    let expected = f.workspace.join("thermostat").join("index.html");
    assert_eq!(resolve(&f.workspace, "thermostat/index.html").unwrap(), expected);
    assert_eq!(resolve(&f.workspace, "./thermostat/../thermostat/index.html").unwrap(), expected);
    assert_eq!(resolve(&f.workspace, expected.to_str().unwrap()).unwrap(), expected);
    let through_link = f.linked_workspace.join("thermostat/index.html");
    assert_eq!(resolve(&f.linked_workspace, through_link.to_str().unwrap()).unwrap(), expected);
}

/// ts: paths outside the workspace, symlink escapes, other types and folders are refused
#[test]
fn paths_outside_the_workspace_symlink_escapes_other_types_and_folders_are_refused() {
    let f = fixture();
    rejects(&f.workspace, "../outside.html", "inside this workspace");
    rejects(&f.workspace, f.base.join("outside.html").to_str().unwrap(), "inside this workspace");
    rejects(&f.workspace, "escape.html", "inside this workspace");
    rejects(&f.workspace, "thermostat/style.css", "HTML and PDF");
    rejects(&f.workspace, "folder.html", "Only files");
    rejects(&f.workspace, "missing.html", "no longer exists");
}
