//! port-of: main/services/aiden-remote-approval-schedule.test.ts

use std::path::PathBuf;

use aiden_schedule::remote_approval::{
    AIDEN_REMOTE_APPROVAL_SCHEDULE_TEXT_LIMIT, approval_schedule_card, parse_aiden_remote_approval_schedule,
};
use serde_json::{Value, json};

const NEXT_RUN: i64 = 1_792_771_200_000; // 2026-10-23T16:00:00.000Z

fn details(overrides: Value) -> Value {
    let mut base = json!({
        "kind": "scheduled-task",
        "action": "create",
        "taskId": null,
        "expectedUpdatedAt": null,
        "enabled": true,
        "name": "Morning briefing",
        "prompt": "Summarize overnight commits.\nFlag anything that broke the build.",
        "script": null,
        "cron": "0 9 * * 1-5",
        "timezone": "America/Los_Angeles",
        "nextRunAt": NEXT_RUN,
        "notify": true,
        "mode": "llm",
        "permission": "read-only",
        "workspaceId": "workspace-1",
        "workspaceName": "Aiden Agent",
        "mcpServerIds": [],
        "mcpServerNames": [],
        "providerId": "openrouter",
        "providerName": "OpenRouter",
        "model": "qwen/qwen3-coder",
        "modelName": "Qwen3 Coder",
        "legacyGlobalMcp": false,
        "schedulerEnabled": true,
    });
    if let (Some(b), Some(o)) = (base.as_object_mut(), overrides.as_object()) {
        for (k, v) in o {
            b.insert(k.clone(), v.clone());
        }
    }
    base
}

/// ts: a scheduled-task approval becomes a card with the facts a person decides on and no ids
#[test]
fn scheduled_task_approval_becomes_card_with_no_ids() {
    let card = approval_schedule_card(&details(json!({}))).unwrap();
    assert!(card.cadence.starts_with("Weekdays at 9:00 AM"), "{}", card.cadence);
    assert_eq!(card.action, "create");
    assert_eq!(card.name, "Morning briefing");
    assert_eq!(card.timezone, "America/Los_Angeles");
    assert_eq!(card.next_run_at.as_deref(), Some("2026-10-23T16:00:00.000Z"));
    assert_eq!(card.mode, "llm");
    assert_eq!(card.permission, "read-only");
    assert_eq!(card.workspace_name.as_deref(), Some("Aiden Agent"));
    assert!(card.connectors.is_empty());
    assert_eq!(card.provider_name.as_deref(), Some("OpenRouter"));
    assert_eq!(card.model_name.as_deref(), Some("Qwen3 Coder"));
    assert!(card.notify);
    assert!(card.enabled);
    assert!(card.scheduler_enabled);
    assert_eq!(card.prompt.as_deref(), Some("Summarize overnight commits.\nFlag anything that broke the build."));
    let wire = serde_json::to_string(&card).unwrap();
    for id in ["workspace-1", "openrouter", "qwen/qwen3-coder", "0 9 * * 1-5"] {
        assert!(!wire.contains(id), "{id} must stay on host");
    }
}

/// ts: a full-access task lists its connectors by name
#[test]
fn full_access_task_lists_connectors_by_name() {
    let card = approval_schedule_card(&details(json!({
        "permission": "full",
        "workspaceId": null,
        "workspaceName": null,
        "mcpServerIds": ["gmail", "linear"],
        "mcpServerNames": ["Gmail", "Linear"],
    })))
    .unwrap();
    assert_eq!(card.permission, "full");
    assert_eq!(card.connectors, vec!["Gmail", "Linear"]);
    assert_eq!(card.workspace_name, None);
}

/// ts: a card names the next run only while the task will run on its own
#[test]
fn card_names_next_run_only_while_task_runs_on_its_own() {
    let cases = [
        ("saved paused", json!({ "action": "update", "taskId": "task-1", "expectedUpdatedAt": 5, "enabled": false })),
        ("scheduling off", json!({ "schedulerEnabled": false })),
        ("being removed", json!({ "action": "remove", "taskId": "task-1", "expectedUpdatedAt": 5 })),
        ("no next run", json!({ "nextRunAt": 0 })),
    ];
    for (label, overrides) in &cases {
        let card = approval_schedule_card(&details(overrides.clone())).unwrap();
        assert_eq!(card.next_run_at, None, "{label}");
    }
    let paused = approval_schedule_card(&details(cases[0].1.clone())).unwrap();
    assert!(!paused.enabled);
    assert_eq!(paused.action, "update");
    assert!(!approval_schedule_card(&details(json!({ "schedulerEnabled": false }))).unwrap().scheduler_enabled);
}

/// ts: a pause or resume card says what the task will be once approved, not what it is while it waits
#[test]
fn pause_or_resume_card_says_what_task_will_be_once_approved() {
    let resumed = approval_schedule_card(&details(json!({
        "action": "resume", "taskId": "task-1", "expectedUpdatedAt": 5, "enabled": false
    })))
    .unwrap();
    assert!(resumed.enabled);
    assert_eq!(resumed.next_run_at.as_deref(), Some("2026-10-23T16:00:00.000Z"));

    let paused = approval_schedule_card(&details(json!({
        "action": "pause", "taskId": "task-1", "expectedUpdatedAt": 5, "enabled": true
    })))
    .unwrap();
    assert!(!paused.enabled);
    assert_eq!(paused.next_run_at, None);

    let ran_now = approval_schedule_card(&details(json!({
        "action": "run_now", "taskId": "task-1", "expectedUpdatedAt": 5, "enabled": false
    })))
    .unwrap();
    assert!(!ran_now.enabled);
    assert_eq!(ran_now.next_run_at, None);
}

/// ts: a script task carries its command and never a model or instructions
#[test]
fn script_task_carries_command_and_no_model() {
    let card = approval_schedule_card(&details(json!({
        "mode": "script",
        "prompt": null,
        "script": "npm outdated --json > reports/outdated.json",
    })))
    .unwrap();
    assert_eq!(card.mode, "script");
    assert_eq!(card.script.as_deref(), Some("npm outdated --json > reports/outdated.json"));
    assert_eq!(card.prompt, None);
    assert_eq!(card.provider_name, None);
    assert_eq!(card.model_name, None);
}

/// ts: long instructions are cut to the wire bound and marked, without splitting a character
#[test]
fn long_instructions_cut_to_wire_bound_without_splitting_surrogate() {
    let exact = "a".repeat(AIDEN_REMOTE_APPROVAL_SCHEDULE_TEXT_LIMIT);
    let fits = approval_schedule_card(&details(json!({ "prompt": exact }))).unwrap();
    assert_eq!(fits.prompt.as_deref(), Some(exact.as_str()));
    assert_eq!(fits.truncated, None);

    let kept = "b".repeat(AIDEN_REMOTE_APPROVAL_SCHEDULE_TEXT_LIMIT - 1);
    let cut = approval_schedule_card(&details(json!({ "prompt": format!("{kept}\u{1f600} and more instructions") })))
        .unwrap();
    assert_eq!(cut.prompt.as_deref(), Some(kept.as_str()));
    assert_eq!(cut.truncated, Some(true));
}

/// ts: the Assistant's own new task gets the same card, and its edits keep the summary
#[test]
fn assistant_new_task_gets_card_edits_keep_summary() {
    let mut proposal = details(json!({}));
    let obj = proposal.as_object_mut().unwrap();
    for k in ["taskId", "expectedUpdatedAt", "enabled", "script", "legacyGlobalMcp"] {
        obj.remove(k);
    }
    obj.insert("kind".to_owned(), json!("assistant-automation"));
    obj.insert("action".to_owned(), json!("create"));

    let card = approval_schedule_card(&proposal).unwrap();
    assert_eq!(card.action, "create");
    assert!(card.enabled);
    assert_eq!(card.next_run_at.as_deref(), Some("2026-10-23T16:00:00.000Z"));
    assert_eq!(card.workspace_name.as_deref(), Some("Aiden Agent"));
    assert!(!serde_json::to_string(&card).unwrap().contains("workspace-1"));

    let mut edit = proposal.clone();
    edit["action"] = json!("edit");
    edit["taskId"] = json!("task-1");
    edit["enabled"] = json!(false);
    assert_eq!(approval_schedule_card(&edit), None);
}

/// ts: other approvals and details that fail validation yield no card
#[test]
fn invalid_details_yield_no_card() {
    let cases = [
        ("missing", json!(null)),
        ("a command approval", json!({ "kind": "command", "command": "rm -rf build" })),
        ("an automation edit", json!({ "kind": "automation", "action": "update", "name": "Nightly" })),
        ("a bidi override in the name", details(json!({ "name": "Morning\u{202e} briefing" }))),
        ("a control character in the prompt", details(json!({ "prompt": "Run\u{0007} now" }))),
        ("connectors on a project task", details(json!({ "mcpServerIds": ["gmail"], "mcpServerNames": ["Gmail"] }))),
    ];
    for (label, value) in cases {
        assert_eq!(approval_schedule_card(&value), None, "{label}");
    }
}

/// ts: the wire validator accepts every shared fixture card and rejects every malformed one
#[test]
fn wire_validator_matches_shared_contract_fixture() {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let fixture_path = manifest_dir.join("../../../protocol/aiden-remote/v1/fixtures/contract.json");
    let raw = std::fs::read_to_string(&fixture_path)
        .unwrap_or_else(|e| panic!("failed to read {}: {e}", fixture_path.display()));
    let fixture: Value = serde_json::from_str(&raw).unwrap();
    let cards = fixture["scheduleCards"]["cards"].as_array().unwrap();
    assert!(!cards.is_empty());
    for entry in cards {
        let label = entry["label"].as_str().unwrap_or("");
        let schedule = &entry["schedule"];
        let parsed = parse_aiden_remote_approval_schedule(schedule)
            .unwrap_or_else(|e| panic!("rejected valid fixture '{label}': {e}"));
        assert_eq!(serde_json::to_value(parsed).unwrap(), *schedule, "{label}");
    }
    let rejected = fixture["scheduleCards"]["rejected"].as_array().unwrap();
    assert!(!rejected.is_empty());
    for entry in rejected {
        let label = entry["label"].as_str().unwrap_or("");
        let schedule = &entry["schedule"];
        let err = parse_aiden_remote_approval_schedule(schedule).unwrap_err();
        assert!(err.contains("Approval schedule"), "{label}: {err}");
    }
}
