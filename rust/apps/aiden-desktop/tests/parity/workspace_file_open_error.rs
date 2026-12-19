//! port-of: renderer/lib/workspace-file-open-error.test.ts

use std::path::Path;

use aiden_feature_bots::bot_panel::{WorkspaceFileOpenErrorPresentation, workspace_file_open_error_presentation};
use aiden_remote_host::workspace_files::read_workspace_file;

/// What the panel shows when the real reader refuses `file`.
fn presented(root: &Path, file: &str) -> WorkspaceFileOpenErrorPresentation {
    let error = read_workspace_file(root, file, None, None).expect_err("the file unexpectedly opened");
    workspace_file_open_error_presentation(&error.to_string())
}

/// ts: files the text editor can never open hide Try again and explain what to do
#[test]
fn files_the_text_editor_can_never_open_hide_try_again_and_explain_what_to_do() {
    let root = tempfile::tempdir().expect("workspace");
    let write = |name: &str, bytes: &[u8]| std::fs::write(root.path().join(name), bytes).expect("write");
    write("logo.png", &[0x89, 0x50, 0x4e, 0x47, 0x00, 0x01]);
    write("latin1.txt", &[0x63, 0x61, 0x66, 0xe9]);
    write("huge.log", &vec![0x61; 1_600_000]);
    write("long.csv", "row\n".repeat(60_000).as_bytes());
    std::fs::create_dir(root.path().join("src")).expect("folder");

    for file in ["logo.png", "latin1.txt", "huge.log", "long.csv", "src"] {
        let presentation = presented(root.path(), file);
        assert!(!presentation.retryable, "{file}");
        assert!(presentation.guidance.is_some_and(|text| !text.is_empty()), "{file} should explain an alternative");
    }
}

/// ts: transient open failures keep Try again
#[test]
fn transient_open_failures_keep_try_again() {
    let root = tempfile::tempdir().expect("workspace");
    let transient = WorkspaceFileOpenErrorPresentation { retryable: true, guidance: None };
    assert_eq!(presented(root.path(), "deleted.ts"), transient);
    assert_eq!(workspace_file_open_error_presentation("Aiden could not open this file."), transient);
}
