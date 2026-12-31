//! main/services/bot-runtime/bot-rules-tool.test.ts.
//!
//! port-of: main/services/bot-runtime/bot-rules-tool.test.ts

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use aiden_approvals::coordinator::AbortSignal;
use aiden_bots::rules::tool::{BOT_LIST_RULES_TOOL_NAME, BotRulesCapabilities, BotRulesSnapshot, bot_list_rules_tool};
use aiden_bots::rules::types::default_bot_rules;
use aiden_json::json;
use aiden_tools::seam::ToolCall;

fn snapshot() -> BotRulesSnapshot {
    BotRulesSnapshot {
        access_mode: "custom".to_owned(),
        approval_mode: "ask".to_owned(),
        capabilities: BotRulesCapabilities {
            web: true,
            browser: true,
            schedules: true,
            tasks: true,
            ..BotRulesCapabilities::default()
        },
        file_mode: "scoped".to_owned(),
        file_locations: 1,
        mcp_tools: 3,
        skills: 2,
        rules: default_bot_rules(),
    }
}

/// ts: bot_list_rules returns structured self-awareness snapshot and respects abort
/// port: "bot_list_rules returns structured self-awareness snapshot and respects abort"
#[test]
fn a_bot_reads_its_access_and_its_rules() {
    let reads = Arc::new(AtomicUsize::new(0));
    let seen = Arc::clone(&reads);
    let tool = bot_list_rules_tool(move || {
        seen.fetch_add(1, Ordering::SeqCst);
        Ok(snapshot())
    });
    assert_eq!(tool.name, BOT_LIST_RULES_TOOL_NAME);
    let read = tool.call(&ToolCall::new("r1", json!({})), None).unwrap();
    let mut read = aiden_json::parse(read.first_text().unwrap()).unwrap();
    let rules = read.as_object_mut().unwrap().remove("rules").unwrap();
    assert_eq!(
        read,
        json!({
            "accessMode": "custom",
            "approvalMode": "ask",
            "capabilities": {
                "web": true, "shell": false, "browser": true, "computer": false,
                "computerUse": false, "schedules": true, "subagents": false, "tasks": true,
            },
            "fileScope": { "mode": "scoped", "locationCount": 1 },
            "mcpToolCount": 3,
            "skillCount": 2,
        })
    );
    let rules = rules.as_array().unwrap();
    assert_eq!(rules.len(), default_bot_rules().len());
    assert!(rules[0].get("behavior").is_some(), "{:?}", rules[0]);

    let stopped = AbortSignal::new();
    stopped.abort();
    let refused = tool.call(&ToolCall::new("r2", json!({})), Some(&stopped)).unwrap_err();
    assert_eq!(refused.message, "Rules lookup was cancelled.");
    assert_eq!(reads.load(Ordering::SeqCst), 1);

    let unreadable = bot_list_rules_tool(|| Err("This Bot's rules can't be read.".to_owned()));
    let refused = unreadable.call(&ToolCall::new("r3", json!({})), None).unwrap_err();
    assert_eq!(refused.message, "This Bot's rules can't be read.", "never the looser defaults");
}
