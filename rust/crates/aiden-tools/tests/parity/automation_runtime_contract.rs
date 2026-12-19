//! port-of: main/services/assistant/automation-runtime-contract.test.ts
//!
//! The folder tools a scheduled or Ask turn is given.

use std::fs;
use std::path::PathBuf;
use std::sync::Arc;

use aiden_core::SystemClock;
use aiden_json::{Value, json};
use aiden_tools::coding::{CodingToolsOptions, build_coding_tools, build_pinned_coding_tools};
use aiden_tools::seam::{ToolCall, ToolSpec};

fn options() -> CodingToolsOptions {
    CodingToolsOptions::new(vec![("PATH".to_owned(), "/usr/bin:/bin".to_owned())], Arc::new(SystemClock::new()))
}

/// A project folder and a folder next to it.
fn project() -> (tempfile::TempDir, PathBuf, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(dir.path()).unwrap();
    let (root, outside) = (base.join("project"), base.join("outside"));
    fs::create_dir(&root).unwrap();
    fs::create_dir(&outside).unwrap();
    (dir, root, outside)
}

/// Why a real call was refused (an error, or a result marked as one), or `None` when it ran.
fn refusal(tools: &[ToolSpec], name: &str, args: Value) -> Option<String> {
    let tool = tools.iter().find(|tool| tool.name == name).unwrap_or_else(|| panic!("missing {name}"));
    match tool.call(&ToolCall::new("call", args), None) {
        Ok(_) => None,
        Err(error) => Some(error.message),
    }
}

/// ts: ordinary Ask tools retain their captured folder when approval is open
#[test]
fn ordinary_ask_tools_retain_their_captured_folder_when_approval_is_open() {
    let (_dir, root, _outside) = project();
    let tools = build_pinned_coding_tools(&root, options(), None).unwrap();
    fs::rename(&root, root.with_extension("retired")).unwrap();
    fs::create_dir(&root).unwrap();
    fs::write(root.join("notes.txt"), "replacement").unwrap();
    for (name, args) in [
        ("run_command", json!({ "command": "touch unapproved-effect", "description": "Touch marker" })),
        ("write_file", json!({ "path": "unapproved-effect", "content": "unapproved" })),
        ("edit_file", json!({ "path": "notes.txt", "old_string": "replacement", "new_string": "unapproved" })),
    ] {
        let refused = refusal(&tools, name, args).unwrap_or_default();
        assert!(refused.contains("workspace root changed"), "{name}: {refused}");
    }
    assert!(!root.join("unapproved-effect").exists());
    assert_eq!(fs::read_to_string(root.join("notes.txt")).unwrap(), "replacement");
}

/// ts: a project automation's file tools refuse paths outside the approved project
#[test]
fn a_project_automations_file_tools_refuse_paths_outside_the_approved_project() {
    let (_dir, root, outside) = project();
    fs::write(root.join("notes.txt"), "inside\n").unwrap();
    fs::write(outside.join("secret.txt"), "outside\n").unwrap();
    let tools = build_coding_tools(&root, options());

    assert_eq!(refusal(&tools, "read_file", json!({ "path": "notes.txt" })), None);
    let absolute = outside.join("secret.txt").to_string_lossy().into_owned();
    for target in [absolute.as_str(), "../outside/secret.txt"] {
        let refused = refusal(&tools, "read_file", json!({ "path": target })).unwrap_or_default();
        assert!(refused.contains("outside the workspace folder"), "{target}: {refused}");
    }
    let planted = outside.join("planted.txt");
    let path = planted.to_string_lossy().into_owned();
    let refused = refusal(&tools, "write_file", json!({ "path": path.as_str(), "content": "x" })).unwrap_or_default();
    assert!(refused.contains("outside the workspace folder"), "{refused}");
    assert!(!planted.exists());
}
