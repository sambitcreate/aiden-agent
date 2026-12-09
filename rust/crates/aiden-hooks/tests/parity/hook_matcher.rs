//! port-of: main/services/hooks/hook-matcher.test.ts

use aiden_hooks::{compile_hook_matcher, hook_matcher_matches, matcher_matches_value};

/// ts: empty and * match every tool
#[test]
fn empty_and_star_match_every_tool() {
    for matcher in [None, Some(""), Some("  "), Some("*")] {
        assert!(hook_matcher_matches(matcher, "run_command"));
        assert!(hook_matcher_matches(matcher, "github__create_issue"));
    }
}

/// ts: a plain list matches exact names in either spelling
#[test]
fn plain_list_matches_exact_names_in_either_spelling() {
    assert!(hook_matcher_matches(Some("Bash"), "run_command"));
    assert!(hook_matcher_matches(Some("run_command"), "run_command"));
    assert!(hook_matcher_matches(Some("Write|Edit"), "edit_file"));
    assert!(hook_matcher_matches(Some("Write, Edit"), "write_file"));
    assert!(hook_matcher_matches(Some("MultiEdit"), "edit_file"));
    assert!(!hook_matcher_matches(Some("Write|Edit"), "read_file"));
    assert!(!hook_matcher_matches(Some("Bas"), "run_command"));
    assert!(!hook_matcher_matches(Some("Edit"), "edit_file_extra"));
}

/// ts: anything else is a regular expression anchored to the whole name
#[test]
fn anything_else_is_regex_anchored_to_whole_name() {
    assert!(hook_matcher_matches(Some("mcp__github__.*"), "github__create_issue"));
    assert!(!hook_matcher_matches(Some("mcp__github__.*"), "gitlab__create_issue"));
    assert!(hook_matcher_matches(Some("Web.*"), "web_fetch"));
    assert!(!hook_matcher_matches(Some("Web.*"), "run_command"));
    assert!(hook_matcher_matches(Some("Ba.h"), "run_command"));
    assert!(!hook_matcher_matches(Some("a.h"), "run_command"));
}

/// ts: an invalid regular expression is rejected and matches nothing
#[test]
fn invalid_regex_is_rejected_and_matches_nothing() {
    assert!(!compile_hook_matcher(Some("(")).is_ok());
    assert!(!hook_matcher_matches(Some("("), "run_command"));
    let long = "x".repeat(600);
    assert!(!compile_hook_matcher(Some(&long)).is_ok());
}

/// ts: value matchers select SessionStart sources and similar fields
#[test]
fn value_matchers_select_session_start_sources() {
    let compiled = compile_hook_matcher(Some("startup|resume")).ok().expect("valid matcher");
    assert!(matcher_matches_value(&compiled, Some("startup")));
    assert!(!matcher_matches_value(&compiled, Some("compact")));
    assert!(!matcher_matches_value(&compiled, None));
}

/// ts: a Bash matcher covers every tool that runs a shell
#[test]
fn bash_matcher_covers_every_shell_tool() {
    for tool in ["run_command", "background_job", "computer_shell"] {
        assert!(hook_matcher_matches(Some("Bash"), tool), "{tool}");
        assert!(hook_matcher_matches(Some("run_command"), tool), "{tool}");
    }
    assert!(!hook_matcher_matches(Some("Bash"), "read_file"));
}

/// ts: a Write matcher also covers generate_image, which can save its image as a workspace file
#[test]
fn write_matcher_covers_generate_image() {
    for matcher in ["Write", "write_file", "Write|Edit"] {
        assert!(hook_matcher_matches(Some(matcher), "generate_image"), "{matcher}");
    }
    assert!(hook_matcher_matches(Some("generate_image"), "generate_image"));
    assert!(!hook_matcher_matches(Some("generate_image"), "write_file"));
    assert!(!hook_matcher_matches(Some("Bash"), "generate_image"));
    assert!(!hook_matcher_matches(Some("Write"), "display_image"));
}
