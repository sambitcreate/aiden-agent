//! port-of: renderer/shared/worktree-on-send.test.ts

use std::process::Command;

use aiden_json::json;
use aiden_worktrees::params::{
    ParsedFirstMessageWorktreeRequest, auto_worktree_branch_name, is_valid_branch_name,
    parse_first_message_worktree_request, unique_branch_name, worktree_branch_slug,
};

/// ts: branch names follow git check-ref-format --branch
#[test]
fn branch_names_follow_git_check_ref_format_branch() {
    let cases = [
        "main",
        "aiden/fix-login",
        "feature/a/b",
        "v1.2",
        "naïve",
        "a-b_c",
        "",
        "-lead",
        "a..b",
        "a b",
        "a~1",
        "a^",
        "a:b",
        "a?",
        "a*",
        "a[b",
        "a\\b",
        "/lead",
        "trail/",
        "a//b",
        "a/.hidden",
        ".hidden",
        "trail.",
        "x.lock",
        "a/x.lock/b",
        "a@{1}",
        "tab\tname",
        "del\u{7f}name",
    ];
    for name in cases {
        // Git itself is the oracle.
        let git = Command::new("git")
            .args(["check-ref-format", "--branch", name])
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .output()
            .expect("git runs");
        assert_eq!(is_valid_branch_name(name), git.status.success(), "{name:?}");
    }
    // `--branch` expands `@` to the current branch instead of judging it; as a
    // new branch name it is refused (`git branch @`).
    assert!(!is_valid_branch_name("@"));
}

/// ts: the auto name is a short ascii slug of the first message
#[test]
fn the_auto_name_is_a_short_ascii_slug_of_the_first_message() {
    let a60 = "a".repeat(60);
    let a40 = format!("aiden/{}", "a".repeat(40));
    let cases: [(&str, &str); 8] = [
        ("Fix the Login bug!", "aiden/fix-the-login-bug"),
        ("  Refactor   parser.ts (again) ", "aiden/refactor-parser-ts-again"),
        ("Café déjà vu", "aiden/cafe-deja-vu"),
        ("日本語だけ", "aiden/new-chat"),
        ("", "aiden/new-chat"),
        ("!!!", "aiden/new-chat"),
        // Whole words up to 40 characters; later words are dropped, not cut.
        (
            "Investigate why the nightly build fails on the release branch",
            "aiden/investigate-why-the-nightly-build-fails",
        ),
        (&a60, &a40),
    ];
    for (seed, expected) in cases {
        assert_eq!(auto_worktree_branch_name(seed), expected, "{seed}");
        assert!(worktree_branch_slug(seed, 40).len() <= 40);
        assert!(is_valid_branch_name(expected));
    }
}

/// ts: unique names add -2, -3… past equal, case-folded, and folder-conflicting branches
#[test]
fn unique_names_add_2_3_past_equal_case_folded_and_folder_conflicting_branches() {
    let none: [&str; 0] = [];
    assert_eq!(unique_branch_name("aiden/fix", &none, 100).as_deref(), Some("aiden/fix"));
    assert_eq!(unique_branch_name("aiden/fix", &["main", "aiden/fix"], 100).as_deref(), Some("aiden/fix-2"));
    assert_eq!(unique_branch_name("aiden/fix", &["aiden/fix", "aiden/fix-2"], 100).as_deref(), Some("aiden/fix-3"));
    assert_eq!(unique_branch_name("aiden/fix", &["Aiden/Fix"], 100).as_deref(), Some("aiden/fix-2"));
    // `aiden/fix/sub` makes `aiden/fix` a folder; it cannot also be a branch.
    assert_eq!(unique_branch_name("aiden/fix", &["aiden/fix/sub"], 100).as_deref(), Some("aiden/fix-2"));
    // A branch named `aiden` blocks every `aiden/…` name.
    assert_eq!(unique_branch_name("aiden/fix", &["aiden"], 100), None);
    assert_eq!(unique_branch_name("aiden/fix", &["aiden/fix", "aiden/fix-2"], 2), None);
}

/// ts: the worktree request parser accepts only a complete, valid request
#[test]
fn the_worktree_request_parser_accepts_only_a_complete_valid_request() {
    let key = "0b8f3c3e-6a4f-4c1e-9d2a-5b7e1f0c2d3a";
    let valid = json!({
        "sourceWorkspaceId": "ws-1",
        "baseRef": "origin/main",
        "fromOrigin": false,
        "idempotencyKey": key.to_uppercase(),
    });
    let with = |field: &str, value: aiden_json::Value| {
        let mut request = valid.clone();
        request.as_object_mut().unwrap().insert(field.to_owned(), value);
        request
    };
    assert_eq!(
        parse_first_message_worktree_request(&valid).unwrap(),
        ParsedFirstMessageWorktreeRequest {
            source_workspace_id: "ws-1".to_owned(),
            base_ref: "origin/main".to_owned(),
            from_origin: false,
            branch_name: None,
            idempotency_key: key.to_owned(),
        }
    );
    assert_eq!(parse_first_message_worktree_request(&with("baseRef", json!("HEAD"))).unwrap().base_ref, "HEAD");
    assert_eq!(
        parse_first_message_worktree_request(&with("branchName", json!("aiden/x"))).unwrap().branch_name.as_deref(),
        Some("aiden/x")
    );
    let bad = [
        json!(null),
        json!([]),
        json!("x"),
        with("idempotencyKey", json!("draft-1")),
        with("sourceWorkspaceId", json!("../ws")),
        with("baseRef", json!("")),
        with("baseRef", json!("-x")),
        with("fromOrigin", json!(1)),
        with("branchName", json!("")),
        with("branchName", json!("a..b")),
        with("extra", json!(true)),
    ];
    for request in &bad {
        assert!(parse_first_message_worktree_request(request).is_err(), "{request:?}");
    }
}
