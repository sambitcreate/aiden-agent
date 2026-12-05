//! The `tool-approval-rules.json` adapter (D22): an "Always" grant lands in the data folder as the
//! codec's exact file text, a reopened rule book still matches it, and "this chat" grants never
//! reach the file. The ignored test hands the written file to the TS loader
//! (`rules-loader.mjs`, after `npm ci`), which must read it back byte for byte.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "tests")]

use std::path::{Path, PathBuf};
use std::process::Command;

use aiden_agent_testkit::{clock, ids};
use aiden_approvals::rules::{
    RuleMatch, TOOL_APPROVAL_RULES_FILE, ToolApprovalRuleTarget, WorkspaceApprovalIdentity,
    normalize_tool_approval_rules_document,
};
use aiden_chat_orchestration::{open_rule_book, open_rules_store};

fn target(tool: &str, pattern: &str) -> ToolApprovalRuleTarget {
    ToolApprovalRuleTarget {
        tool_name: tool.into(),
        pattern: pattern.into(),
        workspace_id: "w1".into(),
        workspace_identity: WorkspaceApprovalIdentity {
            lexical: "/workspace".into(),
            canonical: "/workspace".into(),
            device: "1".into(),
            inode: "2".into(),
            birthtime: "3".into(),
        },
    }
}

/// Grants one "Always" and one "this chat" rule under `root` and returns the file's text.
fn write_rules(root: &Path) -> String {
    let book = open_rule_book(root, clock(), ids());
    book.grant(RuleMatch::Always, "chat-1", &target("run_command", "npm test"), Some("app")).unwrap();
    book.grant(RuleMatch::Chat, "chat-1", &target("edit_file", "src/a.ts"), None).unwrap();
    std::fs::read_to_string(root.join(TOOL_APPROVAL_RULES_FILE)).unwrap()
}

#[test]
fn always_grants_persist_in_the_codec_bytes_and_match_after_reopening() {
    let dir = tempfile::tempdir().unwrap();
    let text = write_rules(dir.path());

    let stored = open_rules_store(dir.path()).load().unwrap();
    assert_eq!(text, stored.to_file_text(), "the file holds the codec's exact text");
    let reread = normalize_tool_approval_rules_document(&aiden_json::parse(&text).unwrap());
    assert_eq!(reread.to_file_text(), text, "normalizing the file changes nothing");
    assert!(text.contains("npm test"));
    assert!(!text.contains("src/a.ts"), "a this-chat grant stays in memory");

    let reopened = open_rule_book(dir.path(), clock(), ids());
    assert_eq!(reopened.match_rule("chat-2", &target("run_command", "npm test")).unwrap(), Some(RuleMatch::Always));
    assert_eq!(reopened.match_rule("chat-1", &target("edit_file", "src/a.ts")).unwrap(), None);
    assert_eq!(reopened.match_rule("chat-1", &target("run_command", "npm run build")).unwrap(), None);
}

/// Needs `npm ci` (the TS loader's preflight); run with `--include-ignored`.
#[test]
#[ignore = "runs the TS loader: needs node, tsx and `npm ci`"]
fn the_ts_loader_reads_the_adapter_file_back_unchanged() {
    let dir = tempfile::tempdir().unwrap();
    let text = write_rules(dir.path());
    let rust = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let file = dir.path().join(TOOL_APPROVAL_RULES_FILE);
    assert_eq!(std::fs::read_to_string(&file).unwrap(), text);
    let output = Command::new("node")
        .current_dir(rust.join(".."))
        .args(["--import", "tsx", "rust/tools/ts-fixtures/approvals-tools/rules-loader.mjs"])
        .arg(&file)
        .output()
        .expect("node runs");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(output.status.success(), "{stdout}{}", String::from_utf8_lossy(&output.stderr));
    assert!(stdout.contains("ok "), "{stdout}");
}
