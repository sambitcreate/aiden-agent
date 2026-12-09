//! port-of: main/handlers/worktree-create-params.test.ts

use aiden_worktrees::params::{MAX_WORKTREE_BRANCH_CHARS, WorktreeCreateParams, parse_worktree_create_params};

/// ts: worktree creation selectors are bounded and branch-safe before Git
#[test]
fn worktree_creation_selectors_are_bounded_and_branch_safe_before_git() {
    assert_eq!(
        parse_worktree_create_params(Some("workspace"), Some("feature/phase-four")).unwrap(),
        WorktreeCreateParams { workspace_id: "workspace".to_owned(), branch: "feature/phase-four".to_owned() }
    );
    // `.length` counts UTF-16 code units: 100 BMP characters are exactly at the limit.
    let wide = "界".repeat(MAX_WORKTREE_BRANCH_CHARS);
    assert_eq!(
        parse_worktree_create_params(Some("workspace"), Some(&wide)).unwrap().branch.encode_utf16().count(),
        MAX_WORKTREE_BRANCH_CHARS
    );
    let invalid = [
        String::new(),
        " x".to_owned(),
        "feature bad".to_owned(),
        "../escape".to_owned(),
        "feature//bad".to_owned(),
        "-option".to_owned(),
        "x".repeat(MAX_WORKTREE_BRANCH_CHARS + 1),
        "😀".repeat(MAX_WORKTREE_BRANCH_CHARS),
        "x".repeat(2 * 1024 * 1024),
    ];
    for branch in &invalid {
        assert!(parse_worktree_create_params(Some("workspace"), Some(branch)).is_err(), "{branch:?}");
    }
    assert!(parse_worktree_create_params(Some(&"w".repeat(2 * 1024 * 1024)), Some("feature/x")).is_err());
}
