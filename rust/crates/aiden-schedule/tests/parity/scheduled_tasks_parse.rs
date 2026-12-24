//! port-of: main/handlers/scheduled-tasks-parse.test.ts

use aiden_schedule::{
    ConnectorWatchCondition, ScheduledTaskConnectorSourceLabels, ScheduledTaskPermission, ScheduledTaskTrigger,
    ScheduledTaskWatchSource, parse_scheduled_task_input,
};
use serde_json::json;

fn valid() -> serde_json::Value {
    json!({
        "name": "Daily brief",
        "mode": "llm",
        "cron": "0 9 * * *",
        "prompt": "Summarize changes.",
    })
}

/// ts: scheduled task parser accepts exact permission values
#[test]
fn parser_accepts_exact_permission_values() {
    assert_eq!(parse_scheduled_task_input(&valid()).unwrap().permission, None);
    let mut ro = valid();
    ro["permission"] = json!("read-only");
    assert_eq!(parse_scheduled_task_input(&ro).unwrap().permission, Some(ScheduledTaskPermission::ReadOnly));
    let mut full = valid();
    full["permission"] = json!("full");
    assert_eq!(parse_scheduled_task_input(&full).unwrap().permission, Some(ScheduledTaskPermission::Full));
}

/// ts: scheduled task parser rejects malformed permission values instead of preserving access
#[test]
fn parser_rejects_malformed_permissions() {
    for bad in [json!("ask"), json!("read_only"), json!(""), json!(null)] {
        let mut v = valid();
        v["permission"] = bad;
        let err = parse_scheduled_task_input(&v).unwrap_err();
        assert!(err.to_lowercase().contains("invalid scheduled task permission"), "{err}");
    }
}

/// ts: renderer task mutations cannot forge the main-owned Assistant execution profile
#[test]
fn renderer_cannot_forge_assistant_execution_profile() {
    let mut v = valid();
    v["executionProfile"] = json!("assistant");
    assert_eq!(parse_scheduled_task_input(&v).unwrap().execution_profile, None);
}

/// ts: scheduled task parser normalizes a bounded exact MCP server scope
#[test]
fn parser_normalizes_bounded_mcp_scope() {
    let mut v = valid();
    v["permission"] = json!("full");
    v["mcpServerIds"] = json!([" gmail ", "gmail", "notion"]);
    assert_eq!(
        parse_scheduled_task_input(&v).unwrap().mcp_server_ids,
        Some(vec!["gmail".to_owned(), "notion".to_owned()])
    );
    let too_many: Vec<String> = (0..17).map(|i| format!("mcp-{i}")).collect();
    for bad in [json!([""]), json!([42]), json!(too_many)] {
        let mut b = valid();
        b["permission"] = json!("full");
        b["mcpServerIds"] = bad;
        let err = parse_scheduled_task_input(&b).unwrap_err();
        assert!(err.contains("MCP server"), "{err}");
    }
}

/// ts: scheduled task parser carries only an explicit boolean Web Search grant
#[test]
fn parser_carries_only_explicit_boolean_web_search() {
    let mut t = valid();
    t["webSearchEnabled"] = json!(true);
    assert_eq!(parse_scheduled_task_input(&t).unwrap().web_search_enabled, Some(true));
    let mut f = valid();
    f["webSearchEnabled"] = json!(false);
    assert_eq!(parse_scheduled_task_input(&f).unwrap().web_search_enabled, Some(false));
    let mut s = valid();
    s["webSearchEnabled"] = json!("true");
    assert_eq!(parse_scheduled_task_input(&s).unwrap().web_search_enabled, None);
}

/// ts: a desktop save can't choose the chat a task posts into
#[test]
fn desktop_save_cannot_set_origin_chat_id() {
    let mut v = valid();
    v["originChatId"] = json!("someone-elses-chat");
    let err = parse_scheduled_task_input(&v).unwrap_err();
    assert!(err.contains("can't be set here"), "{err}");
    assert_eq!(parse_scheduled_task_input(&valid()).unwrap().origin_chat_id, None);
}

/// ts: a task saved with a trigger needs no cron; null drops the trigger and an invalid one is refused
#[test]
fn trigger_needs_no_cron_null_drops_invalid_refused() {
    let trigger_json = json!({
        "kind": "watch",
        "source": { "type": "url", "url": "https://example.com/status" },
        "everyMinutes": 15
    });
    let parsed = parse_scheduled_task_input(&json!({
        "name": "Status",
        "mode": "llm",
        "prompt": "What changed?",
        "trigger": trigger_json
    }))
    .unwrap();
    assert_eq!(parsed.cron, "");
    assert_eq!(
        parsed.trigger,
        Some(Some(ScheduledTaskTrigger::Watch {
            source: ScheduledTaskWatchSource::Url { url: "https://example.com/status".to_owned() },
            every_minutes: 15,
            every_seconds: None,
            agent_proposed: None,
        }))
    );

    let cleared = parse_scheduled_task_input(&json!({
        "name": "Status",
        "mode": "llm",
        "prompt": "What changed?",
        "cron": "0 9 * * *",
        "trigger": null
    }))
    .unwrap();
    assert_eq!(cleared.trigger, Some(None));
    assert_eq!(cleared.cron, "0 9 * * *");

    let omitted = parse_scheduled_task_input(&json!({
        "name": "Status",
        "mode": "llm",
        "cron": "0 9 * * *"
    }))
    .unwrap();
    assert_eq!(omitted.trigger, None);

    let bad_interval = parse_scheduled_task_input(&json!({
        "name": "Status",
        "mode": "llm",
        "trigger": {
            "kind": "watch",
            "source": { "type": "url", "url": "https://example.com/status" },
            "everyMinutes": 1
        }
    }))
    .unwrap_err();
    assert!(bad_interval.contains("5 to 1440"), "{bad_interval}");

    let missing_cron = parse_scheduled_task_input(&json!({
        "name": "Status",
        "mode": "llm",
        "trigger": null
    }))
    .unwrap_err();
    assert!(missing_cron.contains("cron"), "{missing_cron}");
}

/// ts: a connected-app trigger carries only its condition, interval, names and an opaque choice
#[test]
fn connected_app_trigger_validation() {
    let trigger = json!({
        "kind": "connector",
        "everyMinutes": 30,
        "condition": { "kind": "email", "sender": "billing@", "unreadOnly": true },
        "source": { "providerLabel": "iMCP Mail", "accountLabel": "me@example.test", "resourceLabel": "Inbox" },
        "sourceChoiceId": "4C9F5A3E-1D2B-4F6A-9B8C-7D6E5F4A3B2C"
    });
    let parsed = parse_scheduled_task_input(&json!({
        "name": "Bills",
        "mode": "llm",
        "prompt": "File new bills.",
        "trigger": trigger
    }))
    .unwrap();
    assert_eq!(
        parsed.trigger,
        Some(Some(ScheduledTaskTrigger::Connector {
            every_minutes: 30,
            condition: ConnectorWatchCondition::Email {
                unread_only: true,
                sender: Some("billing@".to_owned()),
                subject: None,
            },
            source: ScheduledTaskConnectorSourceLabels {
                provider_label: "iMCP Mail".to_owned(),
                account_label: "me@example.test".to_owned(),
                resource_label: "Inbox".to_owned(),
            },
            source_choice_id: Some("4c9f5a3e-1d2b-4f6a-9b8c-7d6e5f4a3b2c".to_owned()),
        }))
    );

    let mut bad_int = trigger.clone();
    bad_int["everyMinutes"] = json!(5);
    assert!(
        parse_scheduled_task_input(&json!({ "name": "Bills", "mode": "llm", "prompt": "x", "trigger": bad_int }))
            .unwrap_err()
            .contains("15, 30 or 60")
    );

    let mut bad_choice = trigger.clone();
    bad_choice["sourceChoiceId"] = json!("inbox");
    assert!(
        parse_scheduled_task_input(&json!({ "name": "Bills", "mode": "llm", "prompt": "x", "trigger": bad_choice }))
            .is_err()
    );

    let mut with_binding = trigger.clone();
    with_binding["binding"] = json!({ "serverId": "imcp" });
    assert!(
        parse_scheduled_task_input(&json!({ "name": "Bills", "mode": "llm", "prompt": "x", "trigger": with_binding }))
            .is_err()
    );

    let mut bad_source = trigger.clone();
    bad_source["source"]["account"] = json!("private-id");
    assert!(
        parse_scheduled_task_input(&json!({ "name": "Bills", "mode": "llm", "prompt": "x", "trigger": bad_source }))
            .is_err()
    );

    let mut bad_cal = trigger.clone();
    bad_cal["condition"] = json!({ "kind": "calendar", "lookAheadMinutes": 5, "timezone": "UTC" });
    assert!(
        parse_scheduled_task_input(&json!({ "name": "Soon", "mode": "llm", "prompt": "x", "trigger": bad_cal }))
            .is_err()
    );
}
