//! port-of: renderer/shared/assistant.test.ts
//!
//! Every detail kind but Form Fill, whose guard is `aiden-feature-approvals`' own.

use aiden_json::{Value, json};
use aiden_remote_host::approval_details::project_approval_details;

fn accepted(details: &Value) -> bool {
    project_approval_details(Some(details)).is_some()
}

/// `base` with these fields set.
fn with(base: &Value, fields: Value) -> Value {
    let (Value::Object(mut record), Value::Object(fields)) = (base.clone(), fields) else { panic!("objects") };
    for (key, value) in fields.iter() {
        record.insert(key.as_str(), value.clone());
    }
    Value::Object(record)
}

fn mcp_mutation() -> Value {
    json!({
        "kind": "subagent-mcp-mutation",
        "childLabel": "Publisher",
        "serverId": "docs",
        "toolName": "publish",
        "connectionDigestPrefix": "aaaaaaaaaaaa",
        "schemaDigestPrefix": "bbbbbbbbbbbb",
        "profileDigestPrefix": "cccccccccccc",
        "argumentDigestPrefix": "dddddddddddd",
        "classification": "declared_mutating",
        "destructive": "destructive",
        "idempotency": "not_declared",
        "openWorld": "open",
        "taskSupport": "optional",
        "timeoutMs": 30_000,
        "canonicalArguments": "{\"title\":\"Safe\\u202e title\",\"value\":1}",
        "priorUnknownEffect": false,
        "automaticRetry": false,
        "rollbackAvailable": false,
    })
}

fn automation() -> Value {
    json!({
        "kind": "assistant-automation",
        "action": "create",
        "name": "Daily report",
        "prompt": "Update the report.",
        "cron": "0 9 * * *",
        "timezone": "UTC",
        "nextRunAt": 1_800_000_000_000_i64,
        "notify": true,
        "mode": "llm",
        "permission": "read-only",
        "workspaceId": null,
        "workspaceName": null,
        "mcpServerIds": [],
        "mcpServerNames": [],
        "providerId": "local-provider",
        "providerName": "Local Provider",
        "model": "local-model",
        "modelName": "Local Model",
        "schedulerEnabled": true,
    })
}

fn workspace_write() -> Value {
    json!({
        "kind": "subagent-workspace-write",
        "operation": "edit",
        "childLabel": "Correct the parser",
        "path": "renderer/shared/assistant.ts",
        "workspaceLabel": "Aiden",
        "worktreeLabel": null,
        "isManagedWorktree": false,
        "preDigestPrefix": "0123456789ab",
        "postDigestPrefix": "abcdef012345",
        "beforeBytes": 1_024,
        "afterBytes": 1_080,
        "diffPreview": "- old\n+ new",
        "diffTruncated": false,
        "commandWillRun": false,
        "refuseIfChanged": true,
    })
}

fn scheduled_task() -> Value {
    json!({
        "kind": "scheduled-task",
        "action": "create",
        "taskId": null,
        "expectedUpdatedAt": null,
        "enabled": true,
        "name": "Inbox monitor",
        "prompt": "Summarize inbox changes.",
        "script": null,
        "cron": "0 9 * * *",
        "timezone": "UTC",
        "nextRunAt": 1_800_000_000_000_i64,
        "notify": true,
        "mode": "llm",
        "permission": "full",
        "workspaceId": null,
        "workspaceName": null,
        "mcpServerIds": ["gmail"],
        "mcpServerNames": ["Gmail"],
        "providerId": "local-provider",
        "providerName": "Local Provider",
        "model": "local-model",
        "modelName": "Local Model",
        "legacyGlobalMcp": false,
        "schedulerEnabled": true,
    })
}

/// ts: standard schedule approval details bind exact action, content, and scope
#[test]
fn standard_schedule_approval_details_bind_exact_action_content_and_scope() {
    let base = scheduled_task();
    assert!(accepted(&base));
    assert!(!accepted(&with(&base, json!({ "action": "update" }))));
    assert!(accepted(&with(&base, json!({ "action": "update", "taskId": "task-1", "expectedUpdatedAt": 4 }))));
    assert!(!accepted(&with(&base, json!({ "mcpServerNames": [] }))));
    assert!(!accepted(&with(&base, json!({ "prompt": "Unsafe\u{2028}line" }))));
}

/// ts: Assistant automation details require a matching project identity for Full access
#[test]
fn assistant_automation_details_require_a_matching_project_identity_for_full_access() {
    let base = automation();
    let project = json!({ "permission": "full", "workspaceId": "workspace-1", "workspaceName": "Website" });
    let gmail = json!({ "mcpServerIds": ["gmail"], "mcpServerNames": ["Gmail"] });
    assert!(accepted(&base));
    assert!(accepted(&with(&base, project.clone())));
    assert!(!accepted(&with(&with(&base, project), gmail.clone())));
    assert!(!accepted(&with(&base, json!({ "permission": "full" }))));
    assert!(accepted(&with(&with(&base, gmail.clone()), json!({ "permission": "full" }))));
    assert!(!accepted(&with(&base, gmail)));
    assert!(!accepted(&with(&base, json!({ "permission": "full", "mcpServerIds": ["gmail"], "mcpServerNames": [] }))));
    assert!(!accepted(&with(&base, json!({ "workspaceId": "workspace-1", "workspaceName": null }))));
}

/// ts: Assistant edit approvals require an exact task identity and enabled state
#[test]
fn assistant_edit_approvals_require_an_exact_task_identity_and_enabled_state() {
    let base = automation();
    assert!(accepted(&with(&base, json!({ "action": "edit", "taskId": "task-1", "enabled": true }))));
    assert!(!accepted(&with(&base, json!({ "action": "edit", "enabled": true }))));
    assert!(!accepted(&with(&base, json!({ "action": "edit", "taskId": "task-1" }))));
    assert!(!accepted(&with(&base, json!({ "taskId": "task-1" }))));
}

/// ts: subagent workspace-write details accept only exact bounded truthful fields
#[test]
fn subagent_workspace_write_details_accept_only_exact_bounded_truthful_fields() {
    let base = workspace_write();
    assert!(accepted(&base));
    assert!(accepted(&with(&base, json!({ "diffPreview": "- old\n+ new\n" }))));
    assert!(accepted(&with(&base, json!({ "isManagedWorktree": true, "worktreeLabel": "feature/approval-ui" }))));
    for invalid in [
        json!({ "extra": true }),
        json!({ "operation": "delete" }),
        json!({ "childLabel": "Unsafe\nlabel" }),
        json!({ "path": "/tmp/outside" }),
        json!({ "path": "src/../outside" }),
        json!({ "path": "src\\outside" }),
        json!({ "path": "src//file.ts" }),
        json!({ "worktreeLabel": "feature/x", "isManagedWorktree": false }),
        json!({ "worktreeLabel": null, "isManagedWorktree": true }),
        json!({ "preDigestPrefix": "ABCDEF012345" }),
        json!({ "postDigestPrefix": "too-short" }),
        json!({ "beforeBytes": -1 }),
        json!({ "afterBytes": 9_007_199_254_740_991_i64 }),
        json!({ "diffPreview": "   \n" }),
        json!({ "diffPreview": "+ unsafe\u{202e}" }),
        json!({ "commandWillRun": true }),
        json!({ "refuseIfChanged": false }),
    ] {
        assert!(!accepted(&with(&base, invalid.clone())), "{invalid:?}");
    }
}

/// ts: subagent create approvals bind absence while edits bind a preimage
#[test]
fn subagent_create_approvals_bind_absence_while_edits_bind_a_preimage() {
    let base = workspace_write();
    assert!(accepted(&with(&base, json!({ "operation": "create", "preDigestPrefix": null, "beforeBytes": 0 }))));
    assert!(!accepted(&with(&base, json!({ "operation": "create" }))));
    assert!(!accepted(&with(&base, json!({ "preDigestPrefix": null }))));
}

/// ts: workspace-write display fields reject bidi controls and Unicode line separators
#[test]
fn workspace_write_display_fields_reject_bidi_controls_and_unicode_line_separators() {
    let base = workspace_write();
    for character in ['\u{61c}', '\u{200e}', '\u{200f}', '\u{2028}', '\u{2029}'] {
        for invalid in [
            json!({ "childLabel": format!("child{character}label") }),
            json!({ "path": format!("src/{character}file.ts") }),
            json!({ "workspaceLabel": format!("work{character}space") }),
            json!({ "isManagedWorktree": true, "worktreeLabel": format!("feature/{character}write") }),
            json!({ "diffPreview": format!("- old\n+ new{character}line") }),
        ] {
            assert!(!accepted(&with(&base, invalid.clone())), "{invalid:?}");
        }
    }
}

/// ts: MCP mutation details require exact canonical safe arguments and literal safeguards
#[test]
fn mcp_mutation_details_require_exact_canonical_safe_arguments_and_literal_safeguards() {
    let base = mcp_mutation();
    assert!(accepted(&base));
    for invalid in [
        json!({ "extra": true }),
        json!({ "classification": "read" }),
        json!({ "connectionDigestPrefix": "short" }),
        json!({ "timeoutMs": 0 }),
        json!({ "automaticRetry": true }),
        json!({ "rollbackAvailable": true }),
        json!({ "canonicalArguments": "{\"value\":1,\"title\":\"out of order\"}" }),
        json!({ "canonicalArguments": "{\"title\":\"raw\u{202e}\",\"value\":1}" }),
        json!({ "canonicalArguments": "[]" }),
    ] {
        assert!(!accepted(&with(&base, invalid.clone())), "{invalid:?}");
    }
}
