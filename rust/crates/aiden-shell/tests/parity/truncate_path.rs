//! port-of: renderer/lib/truncate-path.test.ts

use aiden_shell::sidebar::{DEFAULT_PATH_TRUNCATE_LENGTH, truncate_path_middle};

fn js_len(text: &str) -> usize {
    text.encode_utf16().count()
}

/// ts: returns short paths unchanged
#[test]
fn returns_short_paths_unchanged() {
    assert_eq!(truncate_path_middle("/Users/me/project", DEFAULT_PATH_TRUNCATE_LENGTH), "/Users/me/project");
    assert_eq!(truncate_path_middle("relative/path", DEFAULT_PATH_TRUNCATE_LENGTH), "relative/path");
}

/// ts: keeps the path root and leaf with a middle ellipsis
#[test]
fn keeps_the_path_root_and_leaf_with_a_middle_ellipsis() {
    let path = "/Users/sambitbiswas/projects/aiden-macos/.worktrees/origin-main";
    let truncated = truncate_path_middle(path, DEFAULT_PATH_TRUNCATE_LENGTH);
    assert!(js_len(&truncated) <= DEFAULT_PATH_TRUNCATE_LENGTH, "{truncated}");
    assert!(truncated.starts_with("/Users/"), "{truncated}");
    assert!(truncated.ends_with("origin-main"), "{truncated}");
    assert!(truncated.contains('…'), "{truncated}");
    assert_ne!(truncated, path);
}

/// ts: shows beginning and end instead of end-only truncation
#[test]
fn shows_beginning_and_end_instead_of_end_only_truncation() {
    assert_eq!(truncate_path_middle("/Users/sambitbiswas/projects/aiden-macos", 28), "/Users/…/aiden-macos");
}

/// ts: falls back to character middle truncation for separator-less strings
#[test]
fn falls_back_to_character_middle_truncation_for_separator_less_strings() {
    assert_eq!(truncate_path_middle("abcdefghijklmnopqrstuvwxyz", 11), "abcde…vwxyz");
}

/// ts: handles tiny budgets and empty input
#[test]
fn handles_tiny_budgets_and_empty_input() {
    assert_eq!(truncate_path_middle("/Users/long/path", 0), "");
    assert_eq!(truncate_path_middle("/Users/long/path", 1), "…");
    assert_eq!(truncate_path_middle("   ", 10), "   ");
}

/// ts: supports Windows-style separators
#[test]
fn supports_windows_style_separators() {
    let path = "C:\\Users\\sambitbiswas\\projects\\aiden-macos\\.worktrees\\origin-main";
    let truncated = truncate_path_middle(path, 40);
    assert!(js_len(&truncated) <= 40, "{truncated}");
    assert!(truncated.starts_with("C:\\Users\\"), "{truncated}");
    assert!(truncated.ends_with("origin-main"), "{truncated}");
    assert!(truncated.contains('…'), "{truncated}");
}
