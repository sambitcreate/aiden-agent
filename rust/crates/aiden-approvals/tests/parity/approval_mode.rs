//! port-of: main/services/approval-gate/approval-mode.test.ts
//!
//! The global mode and a workspace's policy: no existing install lands on
//! Auto, a Full workspace keeps its reach, and what a workspace writes stays
//! readable, never wider, by the previous release.

use aiden_approvals::approval_mode::{
    ApprovalMode, ApprovalModeMigrationEvidence, MacGrantClass, WorkspaceApprovalChange, approval_mode_after_upgrade,
    effective_approval_mode, parse_approval_settings_patch, workspace_approval_patch, workspace_approval_policy,
};
use aiden_approvals::gate::GateAccess;
use aiden_approvals::run_approval::{LegacyAccess, legacy_access_of};
use aiden_approvals::workspace_tool_approval::{RunModeGrants, WorkspaceToolApprovalInput, workspace_tool_approval};
use aiden_json::{Value, json};

/// ts: migration: no install already in use is moved to Auto
#[test]
fn migration_no_install_already_in_use_is_moved_to_auto() {
    let evidence =
        |stored, upgraded_profile, in_use| ApprovalModeMigrationEvidence { stored, upgraded_profile, in_use };
    for e in [evidence(false, true, false), evidence(false, false, true), evidence(false, true, true)] {
        assert_eq!(approval_mode_after_upgrade(e), Some(ApprovalMode::Ask), "{e:?}");
    }
    assert_eq!(approval_mode_after_upgrade(evidence(false, false, false)), None);
    assert_eq!(approval_mode_after_upgrade(evidence(true, true, true)), None);
}

/// ts: a fresh install is Auto once a usable model exists, else Ask; a stored mode is kept
#[test]
fn a_fresh_install_is_auto_once_a_usable_model_exists_else_ask_a_stored_mode_is_kept() {
    let mode = |settings: Value, usable| effective_approval_mode(Some(&settings), usable);
    assert_eq!(mode(json!({"approvalModeOrigin": "fresh"}), true), ApprovalMode::Auto);
    assert_eq!(mode(json!({"approvalModeOrigin": "fresh"}), false), ApprovalMode::Ask);
    assert_eq!(mode(json!({}), true), ApprovalMode::Ask);
    assert_eq!(mode(json!({"approvalMode": "auto"}), false), ApprovalMode::Ask);
    assert_eq!(mode(json!({"approvalMode": "ask"}), true), ApprovalMode::Ask);
    assert_eq!(mode(json!({"approvalMode": "never"}), false), ApprovalMode::Never);
    assert_eq!(mode(json!({"approvalMode": "yolo"}), true), ApprovalMode::Ask);
}

/// ts: a Full workspace becomes customized Never ask with shell and files allowed: the same reach
#[test]
fn a_full_workspace_becomes_customized_never_ask_with_shell_and_files_allowed_the_same_reach() {
    let policy = workspace_approval_policy(Some(&json!({"permission": "full"})), ApprovalMode::Ask);
    let mut sorted: Vec<&str> = policy.mac_grants.iter().map(|g| g.as_str()).collect();
    sorted.sort_unstable();
    assert_eq!((policy.mode, policy.customized, sorted), (ApprovalMode::Never, true, vec!["files", "shell"]));
    assert_eq!(legacy_access_of(&policy), LegacyAccess::Full);
    for (tool, args) in [
        ("run_command", json!({"command": "npm test"})),
        ("edit_file", json!({"path": "src/a.ts", "oldText": "a", "newText": "b"})),
        ("write_file", json!({"path": "src/b.ts", "content": "x"})),
        ("browser_click", json!({"ref": "e1"})),
    ] {
        let mut input = WorkspaceToolApprovalInput::new(tool, args, GateAccess::Full);
        input.workspace_id = Some("w".to_owned());
        let legacy = workspace_tool_approval(&input).decision.outcome();
        input.approval = Some(RunModeGrants { mode: policy.mode, mac_grants: policy.mac_grants.clone() });
        let migrated = workspace_tool_approval(&input).decision.outcome();
        assert_eq!(legacy, "allow", "{tool}");
        assert_eq!(migrated, legacy, "{tool}");
    }
}

/// ts: Ask first follows the global mode; No access is Chat only
#[test]
fn ask_first_follows_the_global_mode_no_access_is_chat_only() {
    let ask = workspace_approval_policy(Some(&json!({"permission": "ask"})), ApprovalMode::Auto);
    assert_eq!(ask.mode, ApprovalMode::Auto);
    assert!(!ask.customized);
    assert_eq!(legacy_access_of(&ask), LegacyAccess::Ask);
    let none = workspace_approval_policy(Some(&json!({"permission": "none"})), ApprovalMode::Never);
    assert!(none.chat_only);
    assert_eq!(legacy_access_of(&none), LegacyAccess::None);
}

/// ts: changing a migrated Full workspace keeps its grants visible and is never read wider by the previous release
#[test]
fn changing_a_migrated_full_workspace_keeps_its_grants_visible_and_is_never_read_wider_by_the_previous_release() {
    let change = |mode| WorkspaceApprovalChange { mode, ..WorkspaceApprovalChange::default() };
    let patch = workspace_approval_patch(&json!({"permission": "full"}), change(Some(Some(ApprovalMode::Ask))));
    assert_eq!(
        patch.to_value(),
        json!({"permission": "ask", "approvalMode": "ask", "macGrants": {"shell": true, "files": true}})
    );
    let stored = json!({"permission": "ask", "approvalMode": "ask", "macGrants": {"shell": true, "files": true}});
    assert_eq!(stored.get("permission").and_then(Value::as_str), Some("ask"));
    let after = workspace_approval_policy(Some(&stored), ApprovalMode::Never);
    assert_eq!(after.mode, ApprovalMode::Ask);
    assert!(after.customized);
    let follow_global = workspace_approval_patch(&stored, change(Some(None)));
    assert_eq!(follow_global.approval_mode, None);
    let without_mode = json!({"permission": "ask", "macGrants": {"shell": true, "files": true}});
    let revoked = workspace_approval_patch(
        &without_mode,
        WorkspaceApprovalChange { revoke_mac: Some(MacGrantClass::Shell), ..WorkspaceApprovalChange::default() },
    );
    assert_eq!(revoked.to_value().get("macGrants").cloned(), Some(json!({"files": true})));
}

/// ts: settings patches accept only the three modes and never the migration marker
#[test]
fn settings_patches_accept_only_the_three_modes_and_never_the_migration_marker() {
    let never = parse_approval_settings_patch(&json!({"approvalMode": "never"})).unwrap();
    assert_eq!(
        (never.approval_mode, never.approval_changes_seen, never.approval_model),
        (Some(ApprovalMode::Never), false, None)
    );
    assert!(parse_approval_settings_patch(&json!({"approvalMode": "full"})).is_err());
    let marker = parse_approval_settings_patch(&json!({"approvalModeOrigin": "upgrade"})).unwrap();
    assert_eq!((marker.approval_mode, marker.approval_model), (None, None));
    let model =
        parse_approval_settings_patch(&json!({"approvalModel": {"providerId": "ollama", "model": "qwen3"}})).unwrap();
    assert_eq!(model.approval_model, Some(Some(("ollama".to_owned(), "qwen3".to_owned()))));
    let cleared = parse_approval_settings_patch(&json!({"approvalModel": null})).unwrap();
    assert_eq!(cleared.approval_model, Some(None));
    assert!(parse_approval_settings_patch(&json!({"approvalModel": {"providerId": 3}})).is_err());
}
