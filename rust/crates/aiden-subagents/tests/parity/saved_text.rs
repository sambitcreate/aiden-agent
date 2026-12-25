//! rust-only: files of helper runs are read by Electron too. It refuses a file when its own filter would
//! change a text in it, so the expectations here are what main's functions return at f50cd3847e.

use aiden_subagents::run_store_core::{
    SubagentRunStoreV1, SubagentRunStoreV1Options, parse_subagent_run_database_v1_for_migration,
};
use aiden_subagents::safe_text::{sanitize_subagent_snapshot_text, sanitize_subagent_text};
use serde_json::{Value, json};

const SECRET: &str = "q7Zp0xW3vN8mT2";

// rust-only: main has no wider rule to agree with.
#[test]
fn a_masked_name_in_a_run_reads_as_main_writes_it() {
    for (text, expected) in [
        ("Set DB_PASS={} in .env", "Set DB_PASS=[REDACTED ENVIRONMENT VALUE]"),
        ("OPENAI_KEY: {}", "OPENAI_KEY: [REDACTED ENVIRONMENT VALUE]"),
        ("PGPASSWORD: {}", "PGPASSWORD: [REDACTED ENVIRONMENT VALUE]"),
        ("botToken={}", "botToken=[REDACTED ENVIRONMENT VALUE]"),
        ("botToken: '{}'", "botToken: [REDACTED]"),
        ("SECRET_KEY_BASE=[REDACTED]", "SECRET_KEY_BASE=[REDACTED ENVIRONMENT VALUE]"),
        ("DB_PASS=[REDACTED ENVIRONMENT VALUE]", "DB_PASS=[REDACTED ENVIRONMENT VALUE]"),
        ("The config has botToken: [REDACTED].", "The config has botToken: [REDACTED]."),
        ("API_KEY={}", "API_KEY=[REDACTED]"),
        ("DB_PASS:\n  {}\nend", "DB_PASS:[REDACTED ENVIRONMENT VALUE]\nend"),
        ("JWT_SECRET:\n  {}\n\n  more\n\nend", "JWT_SECRET:[REDACTED]\n\nend"),
        ("the next_page_token: {}", "the next_page_token: [REDACTED]"),
        ("token => token.id", "token =[REDACTED]"),
    ] {
        assert_eq!(sanitize_subagent_snapshot_text(&text.replace("{}", SECRET)), expected);
    }
    // More on the line after a mask can be the secret itself.
    let echoed = sanitize_subagent_text(&format!("botToken: [REDACTED] {SECRET}"));
    assert_eq!(echoed, "botToken: [REDACTED]");
}

// rust-only: the wider names once hid the whole answer around one mask.
#[test]
fn a_mask_does_not_hide_the_text_around_it() {
    for (text, expected) in [
        ("Run --password {} now", "Run --password [REDACTED] now"),
        ("{\n  \"botToken\": [REDACTED],\n  \"port\": 3000\n}", "{\n  \"botToken\": [REDACTED],\n  \"port\": 3000\n}"),
        ("API_KEY={}\nend", "API_KEY=[REDACTED]\nend"),
        ("export DB_PASS={}\nfi", "export DB_PASS=[REDACTED ENVIRONMENT VALUE]\nfi"),
    ] {
        assert_eq!(sanitize_subagent_snapshot_text(&text.replace("{}", SECRET)), expected);
    }
    // The second half of a cut token still goes.
    let cut = sanitize_subagent_snapshot_text("ghp_abcdefghijklmnop\nqrstuvwxyz0123456789");
    assert!(!cut.contains("qrstuv"), "{cut}");
}

// rust-only: main hides the whole text for each of these; it accepts them once the mark is gone.
#[test]
fn a_mark_that_lost_its_other_half_goes_with_the_value() {
    for (text, expected) in [
        ("- `API_KEY`: {}", "- API_KEY: [REDACTED]"),
        ("Run `API_KEY={}` first", "Run API_KEY=[REDACTED]"),
        ("**password**: {}", "password: [REDACTED]"),
        ("curl -H \"Authorization: Bearer {}\" x", "curl -H Authorization: [REDACTED]"),
        ("Sign in (token: {})", "Sign in ( token: [REDACTED]"),
        ("\"API_KEY\": \"{}\"", "\"API_KEY\": [REDACTED]"),
    ] {
        let text = text.replace("{}", SECRET);
        assert_eq!(sanitize_subagent_snapshot_text(&text), expected);
        assert_eq!(sanitize_subagent_text(&text), expected);
    }
}

// rust-only: runs that Electron saved under its narrower names.
#[tokio::test]
async fn a_v1_store_electron_saved_keeps_its_runs_with_their_text_filtered_again() {
    let line = "smtp_pass: the value is read once";
    let run = json!({
        "version": 1, "runId": "run-1", "groupId": "group-1", "generationId": "generation-1", "childId": "child-1",
        "chatId": "chat-1", "workspaceId": "workspace-1", "revision": 1, "role": "reviewer", "label": line,
        "taskPreview": line, "state": "completed", "startedAt": 10, "updatedAt": 20, "finishedAt": 20,
        "modelId": "test-model", "turns": 2, "tools": 3, "tokens": 40, "activity": line, "latestText": line,
        "terminalMarkdown": format!("All good.\n{line}"), "error": line, "warnings": [line],
    });
    let saved: Value = json!({ "version": 1, "runs": [run], "pendingChatDeletions": [] });
    let migrated = parse_subagent_run_database_v1_for_migration(&saved.to_string()).expect("the store migrates");
    assert_eq!(migrated.runs[0].terminal_markdown.as_deref(), Some("All good.\nsmtp_pass: [REDACTED]"));

    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("private-runs");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("runs.json"), saved.to_string()).unwrap();
    let store = SubagentRunStoreV1::new(&dir, SubagentRunStoreV1Options::default());
    let runs = store.list_by_chat("chat-1").await.unwrap();
    assert_eq!(runs, migrated.runs);
    assert_eq!(runs[0].warnings, ["smtp_pass: [REDACTED]"]);
}
