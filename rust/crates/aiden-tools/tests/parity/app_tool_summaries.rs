//! The approval summaries of the tools that operate Aiden itself (from
//! main/services/git-manage-tool.test.ts and mcp-manage-tool.test.ts).

use aiden_json::json;
use aiden_tools::coding::summarize_tool_call;

/// rust-only: Approval summaries pin branch, remote, head, stageAll, and commit message.
#[test]
fn git_summaries_name_the_branch_the_remote_the_head_and_the_complete_message() {
    assert_eq!(
        summarize_tool_call(
            "aiden_git",
            &json!({"action": "push", "branch": "feat/security", "remote": "origin", "expectedHead": "abcdef0123456789", "setUpstream": true})
        ),
        "Push git branch to remote (branch feat/security, remote origin, head abcdef012345, set upstream)"
    );
    assert_eq!(
        summarize_tool_call(
            "aiden_git",
            &json!({"action": "commit", "message": "fix: a \"quoted\"\nline", "stageAll": false})
        ),
        r#"Commit git changes (staged changes only; runs repository hooks). Complete message (JSON-quoted): "fix: a \"quoted\"\nline""#
    );
    assert_eq!(
        summarize_tool_call("aiden_git", &json!({"action": "create_branch", "branch": "feat/x"})),
        "Git create branch (may run repository hooks): feat/x"
    );
}

#[test]
fn the_other_app_tools_say_what_the_person_is_agreeing_to() {
    for (tool, args, summary) in [
        (
            "aiden_manage_mcp",
            json!({"action": "test", "serverId": "gmail"}),
            "Test/reconnect MCP server gmail (uses stored server credentials)",
        ),
        (
            "aiden_manage_chats",
            json!({"action": "configure", "providerId": "openai", "model": "gpt", "thinkingLevel": "high"}),
            "Configure chat current (model openai/gpt, thinking high)",
        ),
        (
            "aiden_manage_chats",
            json!({"action": "rename", "chatId": "c1", "title": "New \"name\""}),
            r#"Rename chat c1 to "New \"name\"""#,
        ),
        ("aiden_manage_chats", json!({"action": "create"}), "Create new chat in current workspace"),
        (
            "terminal_panel",
            json!({"action": "open"}),
            "Open a new interactive shell session in the workspace terminal panel",
        ),
        ("terminal_panel", json!({"action": "read"}), "Read output from workspace terminal"),
        (
            "terminal_panel",
            json!({"action": "close", "sessionId": "3"}),
            "Close workspace terminal (3) and stop what runs in it",
        ),
        (
            "terminal_panel",
            json!({"action": "send", "sessionId": "3", "input": "rm -rf \"x\"\n"}),
            r#"Send input to workspace terminal (3): "rm -rf \"x\"\n""#,
        ),
        (
            "create_images_studio",
            json!({"action": "run_workflow", "workflowId": "wf-1"}),
            "Run Create Images Studio workflow wf-1 (may incur provider charges)",
        ),
        (
            "aiden_voice",
            json!({"action": "search_dictation_history", "query": " wave 6 ", "limit": 5}),
            "Search global dictation history for \"wave 6\" (limit 5)",
        ),
        ("aiden_voice", json!({"action": "search_dictation_history"}), "Search global dictation history (limit 10)"),
        (
            "pull_request",
            json!({"action": "enable_auto_merge", "pullNumber": 12, "expectedHeadSha": "abc"}),
            "Enable auto-merge PR #12 (squash, head abc)",
        ),
        (
            "pull_request",
            json!({"action": "create", "title": "Fix it", "base": "main", "draft": true}),
            "Create pull request (base main, draft): Fix it",
        ),
        (
            "pull_request",
            json!({"action": "resolve_thread", "threadId": "T1", "isHumanThread": true}),
            "Resolve human PR review thread T1",
        ),
        (
            "aiden_bots",
            json!({"action": "message", "botId": "b1", "text": "Hi\nthere"}),
            r#"Send message to Bot b1. Complete text (JSON-quoted): "Hi\nthere""#,
        ),
    ] {
        assert_eq!(summarize_tool_call(tool, &args), summary);
    }
}

/// Main leaves the description of a new pull request out and cuts a reply at 500 characters
/// (coding-tools.ts:922-933), so the person approves text they never saw.
#[test]
fn text_posted_to_github_is_shown_whole() {
    let body = format!("{}\nand a secret", "x".repeat(15_000));
    let shown = aiden_json::to_string(&json!(body.as_str()));
    let reply = json!({"action": "reply_thread", "threadId": "T1", "isHumanThread": true, "body": body.as_str()});
    assert_eq!(
        summarize_tool_call("pull_request", &reply),
        format!("Reply to human PR review thread T1. Complete text (JSON-quoted): {shown}")
    );
    let create = json!({"action": "create", "title": "Fix it", "body": body.as_str()});
    assert_eq!(
        summarize_tool_call("pull_request", &create),
        format!("Create pull request: Fix it. Complete description (JSON-quoted): {shown}")
    );
}
